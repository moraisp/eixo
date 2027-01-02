use crate::bridge::client::{default_data_dir, BridgeClient};
use crate::bridge::protocol::{
    BridgeEvent, ModelInfo, SessionCreateParams, SessionInfo, SlashCommandInfo,
};
use crate::hot_reload::{self, BinaryWatcher, HotReloadSnapshot};
use crate::plugins::PluginHost;
use crate::state::app::{
    is_orchestrator_slug, is_placeholder_model, osc_app_for_driver, read_git_info, ActivityState,
    AppState, Attachment, BackgroundTaskItem, ClosedBgTaskSnapshot, DocViewerMode,
    DriverAvailability, MessageActionTarget, MessageRole, ModeChoice, ModelCatalog, Overlay,
    PaneRole, PendingQuickReturn, PendingRequest, PickerTab, PopupItem, QueuedPrompt,
    RollbackConfirmState, RollbackConfirmStep, SessionRequest, SessionState, SettingsTab,
    SkillConfirmKind, SkillConfirmState, SkillScopeTab, StashedDraft, SubagentEntry, SubagentState,
    TeamRole, TodoItem, ToolItemState, TurnState, UserInputQuestion,
};
use crate::state::history::{self, SessionIndexEntry};
use crate::state::last_config::LastConfig;
use crate::state::permission::PermissionMode;
use crate::state::plugins::{CardInput, PluginBoard};
use crate::state::settings::{
    clamp_bg_terminal_max_lines, clamp_collapse_paste_lines, clamp_collapsed_prompt_lines,
    clamp_double_esc_force_ms, clamp_max_cached_images, clamp_media_max_edge_px,
    clamp_media_max_png_kb, clamp_media_min_visible_rows, clamp_media_resync_delay_ms,
    clamp_mouse_scroll_lines, clamp_quick_return_secs, clamp_resume_window_turns,
    clamp_toast_duration_secs, clamp_video_max_frame_kb, clamp_video_preview_fps,
    clamp_visible_work_items, HarnessDefaultModel, Settings, TeamExecutor, PERMISSION_KNOBS,
    SESSION_KNOBS, TEAM_KNOBS,
};
use crate::team::tools::TEAM_ACTION;
use crate::ui::attachments::{
    attach_clipboard_image_bytes_with_max_edge, attach_local_file_with_max_edge,
    attach_pasted_text_file, build_scp_command, cleanup_unsent_attachment,
    detect_pasted_file_paths, format_bytes, generate_qr_lines, is_effective_remote_session,
    open_external_url, open_in_default_viewer, open_path_in_default_app, read_clipboard_smart,
    resolve_link_path, ClipboardPayload, OpenKind, OpenRequest, COLLAPSE_PASTE_MIN_CHARS,
    PASTED_TEXT_ATTACHMENT_THRESHOLD_BYTES,
};
use crate::ui::keybindings::{
    action_from_target_id, reset_shortcut, set_shortcut_with_conflict_clear, unbind_shortcut,
    Action, Keybindings,
};
use crate::ui::kitty_media::{
    detect_kitty_support, encode_kitty_delete_all, encode_kitty_delete_all_and_free,
    KittyMediaManager,
};
use crate::ui::layout::{render_app, LayoutAreas};
use crate::ui::overlays::{
    available_harnesses_for_app, filtered_harnesses_for_app, filtered_help_items_for_app,
    filtered_mcp_servers, filtered_resume_entries, filtered_rules, filtered_settings,
    filtered_shortcut_entries, filtered_skill_views, filtered_skills, filtered_turn_jumps,
    format_tok_short, harness_name, help_item_shortcut_target, look_row_count, model_picker_rows,
    one_line, resolved_team_model, setting_value_display, skills_to_dedup, team_driver,
    team_effort, team_harness_choices, team_model_choices, team_model_is_current, team_picker_rows,
    ModelPickerRow, SettingId, TeamPickerRow, UiHit, HARNESS_LIST, MODE_ROWS, SETTINGS_ITEMS,
};
use crate::ui::terminal_proto::{BlockedKind, OscState, TerminalProto};
use crate::ui::text::{command_row, plain_tool_label, sanitize_terminal_text, truncate_display};
use crate::ui::timeline::{MediaControlAction, TimelineHit};
use crate::CliOptions;
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange, Event,
    EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
    MouseButton, MouseEvent, MouseEventKind, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, EndSynchronizedUpdate,
    EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{execute, queue};
use futures_util::StreamExt;
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::layout::Rect;
use ratatui::Terminal;
use serde_json::{json, Value};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;

mod events;
mod fetch;
mod headless;
mod hooks;
mod input;
mod internal;
mod keys;
mod media_share;
mod model;
mod mouse;
mod open;
mod overlay_keys;
mod peers;
mod permissions;
mod plugins;
mod requests;
mod rules;
mod session;
mod settings_cmd;
mod settings_look;
mod slash;
mod team;
mod terminal;
mod tools;
mod transcript;
mod turns;
mod viewer;
mod workers;

use events::*;
use fetch::*;
use hooks::*;
use input::*;
use model::*;
use open::*;
use overlay_keys::*;
use peers::*;
use permissions::*;
use plugins::*;
use requests::*;
use rules::*;
use session::*;
use settings_cmd::*;
use settings_look::*;
use slash::*;
use team::*;
use terminal::*;
use tools::*;
use transcript::*;
use turns::*;
use viewer::*;
use workers::*;

pub(crate) use headless::{prompt_is_for_team, resumed_for_prompt, run_team_prompt, unanswerable};
pub(crate) use model::default_driver;
pub(crate) use permissions::{
    attach_or_create_session_for_headless, check_daemon_supports_expected_mode,
    effective_session_mode, explicit_cli_mode, permission_mode_wire_name,
};
pub(crate) use plugins::{plugins_log_path, world_of};
pub(crate) use session::{
    attach_or_create_session, format_exit_resume_hint, resolve_startup_model_selection,
};
pub(crate) use transcript::transcript_handoff;

pub struct HotReloadPlan {
    pub exe_path: PathBuf,
    pub snapshot_path: PathBuf,
    pub socket: Option<String>,
    pub no_hot_reload: bool,
    pub osc7577_token: Option<String>,
}

pub enum TuiExit {
    Quit {
        resume_hint: Option<String>,
        signal: Option<i32>,
    },
    HotReload(HotReloadPlan),
}

pub(crate) enum InternalMsg {
    /// A result for an executor of the team.
    ForWorker {
        session_id: String,
        msg: Box<InternalMsg>,
    },
    /// Time has passed that the team waits for.
    TeamTick,
    /// What the user answered is to be sent as a prompt.
    AnswerIsPrompt {
        session_id: String,
        prompt: String,
    },
    /// A tool call was gone before its answer.
    ReportsUndelivered(Vec<crate::team::report::Report>),
    /// Changes in the worktree of an executor that is to be closed.
    WorktreeChecked {
        worker: String,
        call_id: Option<String>,
        unmerged: Vec<String>,
    },
    /// What the owner of the viewed session has saved.
    ViewedTurns {
        turns: Vec<TurnState>,
        hidden: usize,
    },
    SessionReady {
        request: SessionRequest,
        info: Result<SessionInfo, String>,
    },
    SessionSwitched {
        request: SessionRequest,
        info: Result<SessionInfo, String>,
        label: String,
        resume: Option<PendingResumeState>,
    },
    BridgeReconnected {
        request: SessionRequest,
        result: Result<(SessionInfo, Option<Value>), String>,
    },
    BridgeReloadResult(Result<bool, String>),
    DaemonInfo(Value),
    FilesList {
        seq: u64,
        files: Vec<String>,
    },
    SlashList {
        seq: u64,
        items: Vec<PopupItem>,
    },
    ItemDetail {
        item_id: String,
        input: Option<String>,
        output: Option<String>,
        diff: Option<String>,
    },
    ModelUpdated {
        session_id: String,
        value: Value,
        show_toast: bool,
        toast_override: Option<String>,
    },
    ModeUpdated {
        session_id: String,
        seq: u64,
        value: Value,
    },
    DriversListed(Result<Vec<DriverAvailability>, String>),
    HarnessModels {
        driver: String,
        result: Result<Vec<ModelInfo>, String>,
    },
    StatusInfo {
        daemon: Option<Value>,
        auth: Option<Value>,
    },
    AuthResult(Result<Value, String>),
    RewindDone {
        request: SessionRequest,
        turns: usize,
        restore_prompt: bool,
        rollback_files: bool,
        result: Result<Value, String>,
    },
    McpList(Result<Value, String>),
    SkillsList(Result<Value, String>),
    RulesList(Result<Value, String>),
    RuleToggled {
        id: String,
        enabled: bool,
        result: Result<Value, String>,
    },
    SkillsActionDone(Result<Value, String>),
    SkillsCheckDone(Result<Value, String>),
    /// `session.compact` was answered. If a compaction has begun, a `turn.completed` ends it.
    CompactAnswered {
        session_id: String,
        begun: bool,
        message: String,
    },
    ClipboardPasted(Result<ClipboardPayload, String>),
    Toast(String),
    SteerSent {
        session_id: String,
        message_id: String,
        seq: Option<u64>,
    },
    SteerFailed {
        session_id: String,
        message_id: String,
        prompt: QueuedPrompt,
        error: String,
    },
    EarlierTurnsLoaded {
        session_id: String,
        range: std::ops::Range<usize>,
        turns: Result<Vec<TurnState>, String>,
    },
    RunSlash(String),
    /// What a click in the bar runs: a shortcut target or a `/command`.
    RunTarget(String),
    Plugin(PluginMsg),
    /// The git branch and worktree of a folder, as they are now.
    GitInfo {
        cwd: String,
        branch: Option<String>,
        worktree: Option<String>,
    },
    TurnResumed {
        mode: String,
    },
    OpenHookDone {
        req: OpenRequest,
        is_remote: bool,
        /// False if the hook is missing or declined the request.
        opened: bool,
    },
    /// The hook could not show this background task, or subagent if `is_subagent`.
    TaskHookFailed {
        id: String,
        is_subagent: bool,
        remove_active_hook: bool,
        error: String,
    },
    /// Whether a subagent's external hook currently shows a side pane (`open` / `closed`).
    SubagentPaneState {
        id: String,
        open: bool,
    },
    /// The changes in the folder, for the diff viewer. Dropped if the viewer was closed meanwhile.
    DiffReady(String),
    /// `turn.start` or `turn.resume` was refused. `prompt` is what the turn would have sent.
    TurnError {
        session_id: String,
        prompt: Option<QueuedPrompt>,
        error: String,
    },
    SubagentStopResult {
        session_id: String,
        subagent_id: String,
        title: String,
        ok: bool,
        clear_local: bool,
        error: Option<String>,
    },
}

/// What the event handlers work on.
struct Ui {
    app: AppState,
    client: BridgeClient,
    tx: mpsc::UnboundedSender<InternalMsg>,
    proto: TerminalProto,
    kitty: KittyMediaManager,
    keybindings: Keybindings,
    /// Where things were drawn last, for the pointer.
    areas: Option<LayoutAreas>,
    drag: Option<MouseDragState>,
    last_click: Option<(Instant, u16, u16, u8)>,
    restored_reload_reason: Option<String>,
    hot_reload_on: bool,
    /// The harness was asked to start for the prompt that is being typed.
    warming: bool,
    /// Set by a key press or a click; the editor needs the terminal, which the event loop owns.
    editor_requested: bool,
    plugins: PluginHost,
    bar_jobs: Vec<BarJob>,
    config_stamps: ConfigStamps,
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub async fn run_tui(
    client: BridgeClient,
    mut opts: CliOptions,
    mut osc7577_token: Option<String>,
    reload_state_path: Option<PathBuf>,
) -> Result<TuiExit, String> {
    hot_reload::sweep_stale_snapshots();
    let self_exe = hot_reload::resolve_self_exe();
    let mut startup_toast: Option<String> = None;
    let reload_snapshot = match reload_state_path.as_deref().map(hot_reload::take_snapshot) {
        Some(Ok(snapshot)) => Some(snapshot),
        Some(Err(e)) => {
            // Better to lose the draft than the conversation.
            opts.resume_id = e.session_id.map(Some);
            startup_toast = Some(format!("Reload lost the draft: {}", e.message));
            None
        }
        None => None,
    };
    if osc7577_token.is_none() {
        if let Some(ref snap) = reload_snapshot {
            osc7577_token = snap.osc7577_token.clone();
        }
    }
    let saved_osc7577_token = osc7577_token.clone();
    let restored_reload_reason = reload_snapshot.as_ref().map(|s| s.reason.clone());

    let cwd = std::env::current_dir()
        .map_err(|e| e.to_string())?
        .to_string_lossy()
        .to_string();
    let mut resumed_entry = if reload_snapshot.is_some() {
        None
    } else if opts.continue_last {
        history::latest_for_cwd(&cwd)
    } else if let Some(Some(ref id)) = opts.resume_id {
        match history::find_session_for_cwd(id, &cwd) {
            Some(entry) => Some(entry),
            None => {
                startup_toast = Some(match history::find_session(id) {
                    Some(other) => format!(
                        "Session {} belongs to another folder ({})",
                        other.session_id,
                        crate::ui::modal::short_cwd_label(&other.cwd)
                    ),
                    None => format!("Session not found: {id}"),
                });
                None
            }
        }
    } else {
        None
    };
    let (settings, settings_problem) = Settings::load();
    startup_toast = startup_toast.or(settings_problem);
    let mut resumed_turns = (Vec::new(), 0);
    let mut resumed_lease: Option<std::sync::Arc<history::SessionOwnerLease>> = None;
    let mut busy_resume_sid: Option<String> = None;
    if opts.view.is_none() {
        if let Some(ref entry) = resumed_entry {
            match history::try_acquire_session_owner(&entry.session_id) {
                Ok(lease) => {
                    let window = clamp_resume_window_turns(settings.resume_window_turns);
                    match history::load_turns_windowed(&entry.session_id, window) {
                        Ok((turns, hidden)) => {
                            lease.note_durable_turns(hidden + turns.len());
                            resumed_turns = (turns, hidden);
                            resumed_lease = Some(lease);
                        }
                        Err(e) => {
                            startup_toast = Some(format!("Could not resume: {e}"));
                            resumed_entry = None;
                        }
                    }
                }
                Err(history::OwnerAcquireError::Busy) => {
                    busy_resume_sid = Some(entry.session_id.clone());
                }
                Err(history::OwnerAcquireError::Io(e)) => {
                    startup_toast = Some(format!("Could not lock session: {e}"));
                    resumed_entry = None;
                }
            }
        }
    }
    let last_config = LastConfig::load();
    let reload_driver = reload_snapshot.as_ref().map(|s| s.driver.as_str());
    let (initial_driver, initial_acp_agent_id, active_last_config) = resolve_startup_config(
        &opts,
        resumed_entry.as_ref(),
        reload_snapshot.is_some(),
        reload_driver,
        last_config.as_ref(),
        is_last_config_driver_available,
        default_driver,
    );
    let mut app = AppState::new(
        cwd.clone(),
        initial_driver.clone(),
        osc_app_for_driver(&initial_driver),
    );
    app.use_settings(settings.clone());
    app.cli_socket = opts.socket.clone();
    app.acp_agent_id = initial_acp_agent_id;
    let mut kitty = KittyMediaManager::new(detect_kitty_support());
    if let Some(ref snap) = reload_snapshot {
        snap.restore_into(&mut app);
        if Settings::config_path().exists() {
            let safe = settings.with_permissions_of(&app.settings);
            app.use_settings(safe);
        }
    } else if let Some(ref entry) = resumed_entry {
        resume_into(&mut app, entry, resumed_turns, &opts);
    }
    if let Some(ref snap) = reload_snapshot {
        // It comes from a version in which nobody had chosen full access.
        if snap.version < 2 && app.permission_mode() == PermissionMode::Bypass {
            app.mode_choice = Some(ModeChoice {
                mode: app.settings.default_mode(),
                due: Some(Instant::now()),
            });
        }
    } else {
        take_modes(&mut app, &opts, resumed_entry.as_ref());
        if app.bypass_all {
            startup_toast.get_or_insert(
                "Bypass is on for all sessions (permission_bypass_all). /bypass turns it off"
                    .into(),
            );
        }
    }
    if let Some(ref msg) = startup_toast {
        app.set_toast(msg.clone());
    }
    if reload_snapshot.is_none() && matches!(opts.resume_id, Some(None)) {
        open_resume_overlay(&mut app);
    }

    let prompt = opts.initial_prompt.as_deref().map(str::trim);
    if let Some(prompt) = prompt.filter(|p| !p.is_empty() && reload_snapshot.is_none()) {
        app.queued_prompts
            .push(QueuedPrompt::new(prompt.into(), Vec::new()));
    }

    let saved_team = crate::team::saved::load(&app.session_id);
    let team_on = if let Some(team) = &saved_team {
        team.on
    } else if let Some(config) = active_last_config {
        config.team_on
    } else {
        app.settings.team_default_on && app.turns.is_empty()
    };
    set_team_on(&mut app, team_on || opts.team);
    let mut proto = TerminalProto::new(osc7577_token, true);
    if let Some(ref session_id) = opts.view {
        // It belongs to another process, so this one only shows it.
        app.role = PaneRole::Viewer;
        app.team = Default::default();
        app.session_extras = Default::default();
        app.session_id = session_id.clone();
        show_saved_turns(&mut app);
        proto = TerminalProto::for_viewer();
    } else if let Some(sid) = busy_resume_sid {
        app.role = PaneRole::Viewer;
        app.team = Default::default();
        app.session_extras = Default::default();
        app.session_id = sid.clone();
        show_saved_turns(&mut app);
        proto = TerminalProto::for_viewer();
        app.set_toast(format!(
            "Session {sid} is open in another terminal — viewing read-only (fork from the owner to branch)"
        ));
    } else if let Some(lease) = resumed_lease {
        app.session_owner = Some(lease);
    } else if !app.session_id.is_empty() {
        // Hot-reload path: acquire the exclusive lease first, then validate against disk.
        match history::try_acquire_session_owner(&app.session_id) {
            Ok(lease) => {
                let window = clamp_resume_window_turns(app.settings.resume_window_turns);
                if let Ok((disk_turns, disk_hidden)) =
                    history::load_turns_windowed(&app.session_id, window)
                {
                    let disk_total = disk_hidden + disk_turns.len();
                    let snap_total = app.hidden_earlier_turns + app.turns.len();
                    let newer_on_disk = disk_total > snap_total
                        || (!disk_turns.is_empty()
                            && disk_turns.last().map(|t| &t.id) != app.turns.last().map(|t| &t.id));
                    if newer_on_disk {
                        app.turns = disk_turns;
                        app.hidden_earlier_turns = disk_hidden;
                    }
                    lease.note_durable_turns(disk_total);
                }
                app.session_owner = Some(lease);
            }
            Err(history::OwnerAcquireError::Busy) => {
                let sid = app.session_id.clone();
                app.role = PaneRole::Viewer;
                app.team = Default::default();
                app.session_extras = Default::default();
                app.session_owner = None;
                show_saved_turns(&mut app);
                proto = TerminalProto::for_viewer();
                app.set_toast(format!(
                    "Session {sid} is open in another terminal — viewing read-only (fork from the owner to branch)"
                ));
            }
            Err(history::OwnerAcquireError::Io(e)) => {
                app.set_toast(format!("Could not lock session {}: {e}", app.session_id));
            }
        }
    }
    let keybindings = Keybindings::load();

    let mut sigterm = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let mut sighup = signal(SignalKind::hangup()).map_err(|e| e.to_string())?;
    // Ctrl+C in an editor that we started reaches us too. Handled by nobody, it does no harm.
    let _sigint = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;
    let mut received_signal: Option<i32> = None;

    enable_raw_mode().map_err(|e| e.to_string())?;
    let mut guard = TerminalGuard::new(false, kitty.enabled);
    guard.restore_before_panic();
    if should_probe_terminal_colors(&app.settings.theme) {
        if let Some(tc) = probe_terminal_colors(Duration::from_millis(80), false) {
            crate::ui::theme::set_detected_terminal_colors(Some(tc));
            app.reload_theme();
        }
    }
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableFocusChange
    )
    .map_err(|e| e.to_string())?;
    enable_mouse_tracking(&mut stdout);
    let kitty_kbd_pushed = execute!(
        stdout,
        PushKeyboardEnhancementFlags(
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
        )
    )
    .is_ok();
    guard.kitty_kbd_pushed = kitty_kbd_pushed;
    app.kitty_enabled = kitty.enabled;

    // Stdout alone writes a frame in pieces of 1 KB.
    let backend = CrosstermBackend::new(io::BufWriter::with_capacity(64 * 1024, stdout));
    let mut terminal = Terminal::new(backend).map_err(|e| e.to_string())?;

    proto.set_cwd(&cwd);
    proto.set_title(&app.title);
    proto.report_status(
        OscState::Idle,
        &app.osc_app,
        None,
        None,
        Some(&app.title),
        Some("Connecting"),
    );
    sync_herdr_resume(&app, &proto);

    // Paint frame 0 immediately before socket/daemon connect completes.
    let _ = terminal.draw(|f| {
        render_app(f, &mut app, &mut kitty);
    });

    let (tx, mut rx_internal) = mpsc::unbounded_channel::<InternalMsg>();
    let mut rx_bridge = client.events();
    restore_workers(&mut app, saved_team.filter(|_| opts.view.is_none()), &tx);

    let mut term_events = Some(EventStream::new());
    let mut tick = tokio::time::interval(Duration::from_millis(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut hq_video_tick = tokio::time::interval(Duration::from_millis(16));
    hq_video_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut config_watcher = crate::state::watch::ConfigWatcher::new();
    let hot_reload_on = opts.view.is_none() && hot_reload::hot_reload_enabled(opts.no_hot_reload);
    let mut binary_watcher = BinaryWatcher::new(self_exe.clone(), hot_reload_on);
    let mut needs_redraw = true;

    let mut ui = Ui {
        app,
        client,
        tx,
        proto,
        kitty,
        keybindings,
        areas: None,
        drag: None,
        last_click: None,
        restored_reload_reason,
        hot_reload_on,
        warming: false,
        editor_requested: false,
        plugins: PluginHost::default(),
        bar_jobs: Vec::new(),
        config_stamps: ConfigStamps::now(),
    };
    ui.load_plugins();
    ui.run_plugins();
    if let Some(problem) = look_problem(&ui.app).filter(|_| startup_toast.is_none()) {
        ui.app.set_toast(problem);
    }
    if ui.app.role == PaneRole::Viewer {
        view_session(&mut ui.app, &ui.client, &ui.tx);
    } else if reload_snapshot.is_some() {
        let params = session_params(&ui.app);
        ui.connect(params);
    } else {
        ui.open_first_session(
            &opts,
            resumed_entry.as_ref(),
            &initial_driver,
            active_last_config,
        );
    }

    while !ui.app.should_quit {
        if needs_redraw {
            needs_redraw = false;
            ui.draw(&mut terminal);
        }

        let Ui { app, kitty, .. } = &ui;
        let spinner_active = app.is_running
            || app.effective_activity().is_active()
            || app.bg_compaction.is_active()
            || app.has_active_running_todo()
            || !app.background_tasks.is_empty()
            || app.has_active_subagents()
            || app.pending_recovery.is_some();
        let needs_anim_tick =
            spinner_active || kitty.has_active_media() || kitty.has_pending_resync();
        let playing_hq_video = kitty.has_playing_hq_video();
        let toast_deadline = app.toast_expires_at();
        let mode_due = mode_due(app);
        let next_due = ui.next_due();

        tokio::select! {
            _ = config_watcher.changed() => {
                needs_redraw |= ui.on_config_changed();
            }
            _ = binary_watcher.updated() => {
                let app = &mut ui.app;
                app.pending_binary_reload = true;
                if app.is_running
                    || !app.pending_requests.is_empty()
                    || !app.queued_prompts.is_empty()
                    || !matches!(app.overlay, Overlay::None)
                {
                    app.set_toast("Update built — will hot-reload when idle");
                }
                needs_redraw = true;
            }
            maybe_ev = async {
                match term_events.as_mut() {
                    Some(stream) => stream.next().await,
                    None => std::future::pending().await,
                }
            } => {
                match maybe_ev {
                    Some(Ok(Event::Key(kev)))
                        if !matches!(kev.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {}
                    Some(Ok(ev)) => {
                        needs_redraw = true;
                        match ev {
                            Event::FocusGained => {
                                ui.proto.set_focused(true);
                                if should_probe_terminal_colors(&ui.app.settings.theme) {
                                    drop(term_events.take());
                                    if let Some(tc) =
                                        probe_terminal_colors(Duration::from_millis(60), true)
                                    {
                                        crate::ui::theme::set_detected_terminal_colors(Some(tc));
                                    }
                                    term_events = Some(EventStream::new());
                                }
                                ui.reload_theme();
                                ui.refresh_git();
                                ui.kitty.files_may_have_changed();
                                ui.kitty.notify_terminal_resync();
                                if binary_watcher.check_updated() {
                                    ui.app.pending_binary_reload = true;
                                }
                                enable_mouse_tracking(&mut io::stdout());
                            }
                            Event::FocusLost => {
                                ui.proto.set_focused(false);
                                ui.drag = None;
                            }
                            Event::Resize(_, _) => {
                                ui.kitty.notify_terminal_resync();
                                enable_mouse_tracking(&mut io::stdout());
                            }
                            Event::Paste(pasted) => ui.on_paste(pasted),
                            Event::Mouse(m) => ui.on_mouse(m),
                            Event::Key(kev) => ui.on_key(kev),
                        }
                    }
                    None | Some(Err(_)) => {
                        ui.app.should_quit = true;
                        ui.app.intentional_exit = false;
                    }
                }
            }
            Some(ev) = rx_bridge.recv() => {
                needs_redraw |= ui.on_bridge_event(ev);
                // Drain bursts of queued bridge events before drawing once.
                for _ in 0..64 {
                    let Ok(more) = rx_bridge.try_recv() else {
                        break;
                    };
                    needs_redraw |= ui.on_bridge_event(more);
                }
            }
            Some(msg) = rx_internal.recv() => {
                needs_redraw = true;
                ui.on_internal(msg);
            }
            _ = hq_video_tick.tick(), if playing_hq_video => {
                needs_redraw |= ui.kitty.tick_media();
            }
            _ = tick.tick(), if needs_anim_tick => {
                if spinner_active {
                    ui.app.spinner_tick = ui.app.spinner_tick.wrapping_add(1);
                    needs_redraw = true;
                }
                if ui.kitty.has_active_media() && ui.kitty.tick_media() {
                    needs_redraw = true;
                }
                needs_redraw |= ui.kitty.has_pending_resync();
            }
            _ = tokio::time::sleep_until(toast_deadline.unwrap_or_else(Instant::now).into()), if toast_deadline.is_some() => {
                if ui.app.active_toast().is_none() {
                    ui.app.status_toast = None;
                }
                needs_redraw = true;
            }
            _ = tokio::time::sleep_until(mode_due.unwrap_or_else(Instant::now).into()), if mode_due.is_some() => {
                apply_mode_choice(&mut ui.app, &ui.client, &ui.tx);
                needs_redraw = true;
            }
            _ = tokio::time::sleep_until(next_due.unwrap_or_else(Instant::now).into()), if next_due.is_some() => {
                needs_redraw |= ui.run_due();
            }
            _ = sigterm.recv() => received_signal = Some(libc::SIGTERM),
            _ = sighup.recv() => received_signal = Some(libc::SIGHUP),
        }
        if std::mem::take(&mut ui.editor_requested) {
            let draft = ui.app.resolve_composer_text_for_send();
            // Drop crossterm's tty reader while the external editor owns `/dev/tty`.
            drop(term_events.take());
            let edit_res = open_external_editor(&draft, &mut guard, &mut ui.kitty).await;
            term_events = Some(EventStream::new());
            match edit_res {
                Ok(updated) => ui.app.set_composer_text(&updated),
                Err(e) => ui.app.set_toast(format!("editor error: {e}")),
            }
            let _ = terminal.clear();
            needs_redraw = true;
        }
        if received_signal.is_some() {
            ui.app.should_quit = true;
            ui.app.intentional_exit = false;
        }
        ui.reload_when_idle();
        if let Some(reason) = ui.app.hot_reload_requested.take() {
            match ui.save_for_reload(self_exe.as_deref(), reason) {
                Ok((exe_path, snapshot_path)) => {
                    drop(guard);
                    return Ok(TuiExit::HotReload(HotReloadPlan {
                        exe_path,
                        snapshot_path,
                        socket: opts.socket,
                        no_hot_reload: opts.no_hot_reload,
                        osc7577_token: saved_osc7577_token,
                    }));
                }
                Err(e) => {
                    ui.app.reload_trusts_files = false;
                    ui.app.set_toast(format!("Reload failed: {e}"));
                }
            }
        }
    }

    let resume_hint = ui.shut_down(received_signal.is_some()).await;
    drop(guard);
    Ok(TuiExit::Quit {
        resume_hint,
        signal: received_signal,
    })
}

/// Continues a session of the history.
fn resume_into(
    app: &mut AppState,
    entry: &history::SessionIndexEntry,
    turns: (Vec<TurnState>, usize),
    opts: &CliOptions,
) {
    app.session_id = entry.session_id.clone();
    (app.turns, app.hidden_earlier_turns) = turns;
    app.title = entry.title.clone();
    app.used_tokens = entry.used_tokens;
    app.context_window = entry.context_window;
    app.model = opts.model.clone().unwrap_or_else(|| entry.model.clone());
    app.effort = opts.effort.clone().or_else(|| entry.effort.clone());
    app.speed = opts.speed.clone().or_else(|| entry.speed.clone());
    app.acp_agent_id = app
        .acp_agent_id
        .take()
        .or_else(|| entry.acp_agent_id.clone());
    app.native_thread_id = entry.native_thread_id.clone();
}

/// Interaction and runtime mode to start in: those of the command line, of the session that goes on,
/// or of the settings.
pub(crate) fn modes_to_start_in(
    opts: &CliOptions,
    resumed: Option<&SessionIndexEntry>,
    settings: &Settings,
) -> (String, String) {
    let default = settings.default_mode();
    let mut interaction = default.interaction();
    let mut runtime = default.runtime().unwrap_or("approval-required");
    if let Some(entry) = resumed {
        interaction = entry.interaction_mode.as_deref().unwrap_or(interaction);
        runtime = entry.chosen_runtime_mode().unwrap_or(runtime);
    }
    if opts.interaction_mode.is_some() || opts.runtime_mode.is_some() {
        interaction = opts.interaction_mode.as_deref().unwrap_or("default");
        runtime = opts.runtime_mode.as_deref().unwrap_or(runtime);
    }
    (interaction.into(), runtime.into())
}

fn take_modes(app: &mut AppState, opts: &CliOptions, resumed: Option<&SessionIndexEntry>) {
    (app.interaction_mode, app.runtime_mode) = modes_to_start_in(opts, resumed, &app.settings);
    app.bypass_all = app.settings.permission_bypass_all;
}

pub(super) fn first_session_params(
    app: &mut AppState,
    opts: &CliOptions,
    resumed: Option<&history::SessionIndexEntry>,
    driver: &str,
    last_config: Option<&LastConfig>,
) -> SessionCreateParams {
    let mut params = session_params(app);
    let (model, effort, speed) = resolve_startup_model_selection_with_last(
        opts,
        resumed,
        &app.settings,
        driver,
        last_config,
    );
    params.model = model;
    params.effort = effort;
    params.speed = speed;
    params
}

impl Ui {
    /// Opens the session that the command line asks for.
    fn open_first_session(
        &mut self,
        opts: &CliOptions,
        resumed: Option<&history::SessionIndexEntry>,
        driver: &str,
        last_config: Option<&LastConfig>,
    ) {
        let params = first_session_params(&mut self.app, opts, resumed, driver, last_config);
        self.connect(params);
    }

    fn connect(&mut self, params: SessionCreateParams) {
        let request = self.app.begin_session_request();
        let permissions = permission_params(&self.app);
        let (client, tx) = (self.client.clone(), self.tx.clone());
        tokio::spawn(async move {
            let info = match client.connect_or_spawn().await {
                Ok(()) => {
                    let _ = client.call("permissions.set", Some(permissions)).await;
                    if let Ok(info) = client.call("daemon.info", None).await {
                        let _ = tx.send(InternalMsg::DaemonInfo(info));
                    }
                    attach_or_create_session(&client, params).await
                }
                Err(e) => Err(with_daemon_log(&e)),
            };
            let _ = tx.send(InternalMsg::SessionReady { request, info });
        });
    }

    /// Starts a harness that is not running once the user types a prompt, so that sending it does
    /// not have to wait for that. Commands do not need it.
    fn warm_harness(&mut self) {
        let app = &self.app;
        let typed = app.composer_text.trim_start();
        let wanted = app.role == PaneRole::Main
            && app.session_state == SessionState::Live
            && app.activity == ActivityState::Reaped
            && !typed.is_empty()
            && !typed.starts_with('/');
        if wanted && !self.warming {
            let client = self.client.clone();
            let params = json!({ "sessionId": app.session_id });
            tokio::spawn(async move { client.call("session.warm", Some(params)).await });
        }
        self.warming = wanted;
    }

    fn draw(&mut self, terminal: &mut Terminal<impl Backend + Write>) {
        self.on_screen(|ui| ui.draw_app(terminal));
    }

    fn draw_app(&mut self, terminal: &mut Terminal<impl Backend + Write>) {
        let Self {
            app,
            kitty,
            areas,
            tx,
            ..
        } = self;
        // Sync media settings BEFORE drawing so first-frame video/image jobs see user settings.
        kitty.max_cached_images = clamp_max_cached_images(app.settings.max_cached_images);
        kitty.max_image_bytes = clamp_media_max_png_kb(app.settings.media_max_png_kb) * 1024;
        kitty.max_image_edge_px = clamp_media_max_edge_px(app.settings.media_max_edge_px);
        kitty.max_video_fps = clamp_video_preview_fps(app.settings.video_preview_fps);
        kitty.max_video_frame_bytes =
            clamp_video_max_frame_kb(app.settings.video_max_frame_kb) * 1024;
        kitty.resync_delay_ms = clamp_media_resync_delay_ms(app.settings.media_resync_delay_ms);
        let mut term_size = (0u16, 0u16);
        // The terminal shows the frame at once, not half of it.
        let _ = queue!(terminal.backend_mut(), BeginSynchronizedUpdate);
        let _ = terminal.draw(|f| {
            let area = f.area();
            term_size = (area.width, area.height);
            *areas = Some(render_app(f, app, kitty));
        });
        let _ = execute!(terminal.backend_mut(), EndSynchronizedUpdate);
        if let Some(areas) = areas {
            let modal_open = !matches!(app.overlay, Overlay::None);
            kitty.pause_hidden_videos(&areas.visible_media, modal_open);
            kitty.sync_visible_slots(&areas.visible_media, modal_open, term_size);
        }
        maybe_prefetch_earlier_turns(app, areas, tx);
        maybe_evict_distant_turns(app, areas);
    }

    /// Switches to a new daemon or a new build once nothing would be interrupted.
    fn reload_when_idle(&mut self) {
        let app = &mut self.app;
        let idle = !app.should_quit
            && app.role == PaneRole::Main
            && !app.is_running
            && !app.team.is_busy()
            && app.pending_requests.is_empty()
            && app.queued_prompts.is_empty()
            && app.activity != ActivityState::Compacting
            && !app.reconnecting_bridge
            && !app.bridge_reloading;
        if !idle {
            return;
        }
        if app.legacy_daemon_reload_pending {
            app.legacy_daemon_reload_pending = false;
            app.bridge_reloading = true;
            trigger_bridge_reload(app, &self.client, &self.tx, false);
        } else if app.pending_binary_reload
            && matches!(app.overlay, Overlay::None)
            && self.drag.is_none()
        {
            app.pending_binary_reload = false;
            app.hot_reload_requested = Some("binary updated".into());
        }
    }

    /// Writes the state for the new build to start from. Returns its path and that of the build.
    fn save_for_reload(
        &mut self,
        exe: Option<&Path>,
        reason: String,
    ) -> Result<(PathBuf, PathBuf), String> {
        let exe = exe
            .filter(|p| hot_reload::is_valid_executable(p))
            .ok_or("the new build is not executable")?;
        self.app.hook_runner.flush(Duration::from_secs(2));
        for worker in &mut self.app.team.workers {
            persist_session_sync(&mut worker.app)?;
        }
        save_team(&mut self.app);
        persist_session_sync(&mut self.app)?;
        let snapshot = HotReloadSnapshot::capture(&self.app, None, reason);
        let path = hot_reload::save_snapshot(&snapshot)?;
        self.kitty.clear_all();
        Ok((exe.to_path_buf(), path))
    }

    /// Saves and closes the session. Returns how to resume it, if there is something to resume.
    async fn shut_down(&mut self, signalled: bool) -> Option<String> {
        let report = self.shut_down_report(signalled).await;
        match (report.save_warning, report.resume_hint) {
            (Some(warn), Some(hint)) => Some(format!("{warn}\n{hint}")),
            (Some(warn), None) => Some(warn),
            (None, hint) => hint,
        }
    }

    /// Saves and closes the session, keeping local transcript save warnings distinct from
    /// the ordinary interactive resume hint.
    async fn shut_down_report(&mut self, signalled: bool) -> ShutdownReport {
        let app = &mut self.app;
        if app.role != PaneRole::Main {
            self.kitty.clear_all();
            self.proto.clear_on_exit(true);
            return ShutdownReport::default();
        }
        let (workers, mut warnings) = park_all_workers_with_warnings(app, &self.tx);
        cleanup_active_hooks(app, &self.tx);
        app.hook_runner.flush(Duration::from_secs(2));
        self.kitty.clear_all();
        let drafts = app
            .stashed_draft
            .take()
            .map(|d| d.attachments)
            .unwrap_or_default();
        let queued = app.queued_prompts.drain(..).flat_map(|q| q.attachments);
        for att in app.attachments.drain(..).chain(drafts).chain(queued) {
            cleanup_unsent_attachment(&att);
        }
        if let Err(err) = persist_session_sync(app) {
            let meta = session_index_meta(app);
            let raw = match history::write_recovery_copy(&meta, &app.turns, app.hidden_earlier_turns)
            {
                Ok(path) => format!(
                    "Warning: failed to save session {}: {err}\nRecovery copy saved to: {}",
                    app.session_id,
                    path.display()
                ),
                Err(rec_err) => format!(
                    "Warning: failed to save session {}: {err} (recovery copy also failed: {rec_err})",
                    app.session_id
                ),
            };
            warnings.push(sanitize_terminal_text(&raw));
        }
        let save_warning = (!warnings.is_empty()).then(|| warnings.join("\n"));
        self.proto.clear_on_exit(app.intentional_exit);
        let mut sessions = workers;
        sessions.extend(Some(app.session_id.clone()).filter(|id| !id.is_empty()));
        let closing = sessions.into_iter().map(|id| {
            let client = self.client.clone();
            async move {
                let params = json!({ "sessionId": id });
                let _ = client.call("session.close", Some(params)).await;
            }
        });
        let closing: Vec<_> = closing.map(tokio::spawn).collect();
        let timeout = Duration::from_millis(if signalled { 400 } else { 1500 });
        let all = async {
            for close in closing {
                let _ = close.await;
            }
        };
        let _ = tokio::time::timeout(timeout, all).await;
        let resume_hint = (app.intentional_exit && has_persisted_turns(app))
            .then(|| format_exit_resume_hint(&app.session_id, app.cli_socket.as_deref()))
            .flatten();
        ShutdownReport {
            resume_hint,
            save_warning,
        }
    }
}

#[derive(Default)]
struct ShutdownReport {
    resume_hint: Option<String>,
    save_warning: Option<String>,
}

#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod permission_tests;
#[cfg(test)]
mod settings_look_tests;
#[cfg(test)]
mod team_tests;
#[cfg(test)]
mod tests;
