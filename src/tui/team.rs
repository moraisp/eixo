//! The tabs of the picker, what closing it applies, and its Team tab.

use super::*;

/// Opens the Model tab, or the Team tab when the session is already in team mode.
pub(super) fn open_model_or_team_picker(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let tab = if app.team.on {
        PickerTab::Team
    } else {
        PickerTab::Model
    };
    open_picker(app, tab, client, tx);
}

pub(super) fn open_picker(
    app: &mut AppState,
    tab: PickerTab,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    keep_highlighted_model(app);
    app.picker.listing = None;
    match tab {
        PickerTab::Harness => open_harness_switcher(app, client, tx),
        PickerTab::Model => {
            if app.picker_switches() {
                let driver = app.picker_driver().to_string();
                request_harness_models(app, driver, client, tx);
            }
            open_model_picker(app);
        }
        PickerTab::Team => open_team_picker(app, client, tx),
    }
}

/// Runs a shortcut that also works inside the picker. Returns whether it took the key.
pub(super) fn run_picker_shortcut(
    app: &mut AppState,
    action: Option<Action>,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) -> bool {
    let Overlay::Picker(tab) = app.overlay else {
        return false;
    };
    match action {
        Some(Action::OpenHarness) => open_picker(app, PickerTab::Harness, client, tx),
        Some(Action::OpenModel) => open_picker(app, PickerTab::Model, client, tx),
        Some(Action::CycleEffort) => cycle_picker_effort(app, true),
        Some(Action::ToggleFast) if tab == PickerTab::Model => cycle_picker_speed(app),
        _ => return false,
    }
    true
}

/// Whether the session can take a choice now. Until it is open, the models on screen may be those
/// of the harness it is leaving.
pub(super) fn picker_can_apply(app: &mut AppState) -> bool {
    if app.session_state == SessionState::Opening {
        app.set_toast("Still connecting...");
        return false;
    }
    true
}

/// Remembers what is highlighted on the Model tab when leaving it for another tab.
fn keep_highlighted_model(app: &mut AppState) {
    if app.overlay == Overlay::Picker(PickerTab::Model) && model_picker_has_changes(app) {
        app.picker.model = resolve_picker_target(app);
    }
}

/// The harness to open a session on when the picker closes. The one in use is opened again only
/// if that failed before.
fn harness_to_open(app: &AppState) -> Option<String> {
    let failed = app.session_state == SessionState::Failed;
    let chosen = app.picker.driver.clone();
    chosen.filter(|driver| failed || *driver != app.driver)
}

fn picker_changes_session(app: &AppState) -> bool {
    let other_model = |chosen: &HarnessDefaultModel| {
        !same_model_choice(&app.catalog(), chosen, &app.session_model())
    };
    harness_to_open(app).is_some() || app.picker.model.as_ref().is_some_and(other_model)
}

/// Applies the choices and closes the picker, or keeps it open if the session cannot take them.
pub(super) fn apply_picker(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if !picker_changes_session(app) || picker_can_apply(app) {
        close_picker(app, None, client, tx);
    }
}

/// Applies the Model tab and leaves team mode so the session runs as a single model.
pub(super) fn apply_model_picker(
    app: &mut AppState,
    leave_team: bool,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if !picker_changes_session(app) || picker_can_apply(app) {
        if leave_team {
            app.picker.team_on = Some(false);
        }
        close_picker(app, None, client, tx);
    }
}

/// Applies the Team tab and turns team mode on unless the user explicitly chose off.
pub(super) fn apply_team_picker(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if !picker_changes_session(app) || picker_can_apply(app) {
        app.picker.team_on.get_or_insert(true);
        close_picker(app, None, client, tx);
    }
}

/// Closes the picker by a click next to it, which also takes the highlighted model.
pub(super) fn dismiss_picker(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    keep_highlighted_model(app);
    close_picker(app, None, client, tx);
}

/// Closes the picker and applies what was chosen in it, with one request to the session at most.
pub(super) fn close_picker(
    app: &mut AppState,
    toast: Option<String>,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let changes_session = picker_changes_session(app);
    let driver = harness_to_open(app);
    let chosen = std::mem::take(&mut app.picker);
    app.close_overlay();
    if let Some(executor) = chosen.executor {
        if executor.clone().normalized() != app.settings.team_executor {
            set_team_executor(app, Some(executor));
        }
    }
    let mut team_blocked = false;
    if let Some(on) = chosen.team_on.filter(|on| *on != app.team.on) {
        switch_team_mode(app, on, client, tx);
        team_blocked = app.team.on != on;
    }
    if !team_blocked {
        if let Some(ref toast) = toast {
            app.set_toast(toast.clone());
        }
    }
    if !changes_session {
        return;
    }
    if app.session_state == SessionState::Opening {
        app.set_toast("Still connecting, so harness and model stay as they were");
        return;
    }
    if let Some(driver) = driver {
        let carry = app.harness_carry_context;
        trigger_switch_harness(app, driver, chosen.model, carry, client, tx);
    } else if let Some(model) = chosen.model {
        select_model(app, model, toast, client, tx);
    }
}

/// Marks a harness for when the picker closes. The session keeps its own until then.
fn choose_harness(
    app: &mut AppState,
    driver: &str,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if driver == app.picker_driver() || (driver != app.driver && !can_leave_session(app)) {
        return;
    }
    app.picker.driver = Some(driver.to_string());
    app.picker.model = None;
    request_harness_models(app, driver.to_string(), client, tx);
}

/// Enter or a click on the Harness tab. Choosing the same harness again is done choosing.
pub(super) fn choose_selected_harness(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let harnesses = filtered_harnesses_for_app(app, &app.overlay_query);
    let Some(&(driver, _, _)) = harnesses.get(app.overlay_selected) else {
        return;
    };
    if driver == app.picker_driver() {
        app.picker.driver = Some(driver.to_string());
        apply_picker(app, client, tx);
    } else {
        choose_harness(app, driver, client, tx);
    }
}

/// Shows the models of the harness that the session has just moved to.
pub(super) fn picker_harness_changed(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.picker.driver.is_none() {
        app.picker.model = None;
    }
    if app.overlay == Overlay::Picker(PickerTab::Team) {
        request_team_models(app, client, tx);
    }
    show_new_models(app);
}

/// Lists models that have just arrived, and keeps what was typed to find one.
fn show_new_models(app: &mut AppState) {
    if app.overlay != Overlay::Picker(PickerTab::Model) {
        picker_models_changed(app);
        return;
    }
    let query = std::mem::take(&mut app.overlay_query);
    open_model_picker(app);
    if !query.is_empty() {
        app.overlay_query = query;
        app.overlay_selected = 0;
        sync_picker_selection(app);
    }
}

/// Fits the picked effort to the row that is now selected.
pub(super) fn sync_picker_selection(app: &mut AppState) {
    if app.overlay == Overlay::Picker(PickerTab::Model) {
        sync_picker_effort_for_selected(app);
    }
}

/// Keeps the selection inside a list that has changed.
pub(super) fn picker_models_changed(app: &mut AppState) {
    if matches!(
        app.overlay,
        Overlay::Picker(PickerTab::Model | PickerTab::Team)
    ) {
        let len = overlay_item_count(app).unwrap_or(0);
        app.overlay_selected = app.overlay_selected.min(len.saturating_sub(1));
        sync_picker_selection(app);
    }
}

/// Asks for the models of a harness, unless they are known.
fn request_harness_models(
    app: &mut AppState,
    driver: String,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.catalog_for(&driver).is_some() || !app.harness_models_loading.insert(driver.clone()) {
        return;
    }
    let (c, txc, cwd) = (client.clone(), tx.clone(), app.cwd.clone());
    tokio::spawn(async move {
        let params = json!({ "driver": driver, "cwd": cwd });
        let result = c.call("driver.probe", Some(params)).await.and_then(|v| {
            serde_json::from_value(v.get("models").cloned().unwrap_or_default())
                .map_err(|e| e.to_string())
        });
        let _ = txc.send(InternalMsg::HarnessModels { driver, result });
    });
}

pub(super) fn apply_harness_models(
    app: &mut AppState,
    driver: String,
    result: Result<Vec<ModelInfo>, String>,
) {
    app.harness_models_loading.remove(&driver);
    let on_model_tab = app.overlay == Overlay::Picker(PickerTab::Model);
    let on_screen = !on_model_tab || app.picker_driver() == driver;
    let result = result.map_err(|e| sanitize_terminal_text(&e));
    app.harness_models.insert(driver, result);
    if on_screen {
        show_new_models(app);
    }
}

pub(super) fn selected_team_row(app: &AppState) -> Option<TeamPickerRow> {
    team_picker_rows(app).get(app.overlay_selected).cloned()
}

fn open_team_picker(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.overlay = Overlay::Picker(PickerTab::Team);
    app.overlay_query.clear();
    app.overlay_selected = 0;
    if app.configured_harnesses.is_none() {
        request_drivers_list(app, client, tx, false);
    }
    request_team_models(app, client, tx);
}

/// The Team tab with the executor selected.
pub(super) fn open_team_tab(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    open_picker(app, PickerTab::Team, client, tx);
    let executor = TeamPickerRow::Harness(TeamRole::Executor);
    let rows = team_picker_rows(app);
    app.overlay_selected = rows.iter().position(|r| *r == executor).unwrap_or(0);
}

/// Has the daemon load the harness of the executors, so that the first of them starts at once.
pub(super) fn warm_executor(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let driver = team_driver(app, TeamRole::Executor);
    if app.team.on && driver != app.driver {
        request_harness_models(app, driver, client, tx);
    }
}

fn request_team_models(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    for role in [TeamRole::Orchestrator, TeamRole::Executor] {
        let driver = team_driver(app, role);
        if driver != app.driver {
            request_harness_models(app, driver, client, tx);
        }
    }
}

/// Left and Right on the Team tab.
pub(super) fn change_team_row(
    app: &mut AppState,
    forward: bool,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    match selected_team_row(app) {
        Some(TeamPickerRow::Mode) => {
            let on = app.picker.team_on.unwrap_or(app.team.on);
            app.picker.team_on = Some(!on);
        }
        Some(TeamPickerRow::Harness(role)) => cycle_team_harness(app, role, forward, client, tx),
        Some(TeamPickerRow::Model(role)) => {
            let choices = team_model_choices(app, role, "");
            let at = choices
                .iter()
                .position(|c| team_model_is_current(app, role, c.slug.as_deref()));
            if let Some(next) = cycled(&choices, at, forward) {
                set_team_model(app, role, next.slug.clone());
            }
        }
        Some(TeamPickerRow::Effort(_)) => cycle_team_effort(app, forward),
        Some(TeamPickerRow::Choice(_)) | None => {}
    }
}

fn cycled<T>(items: &[T], at: Option<usize>, forward: bool) -> Option<&T> {
    let last = items.len().checked_sub(1)?;
    let next = match (at, forward) {
        (Some(at), true) => (at + 1) % items.len(),
        (Some(at), false) => (at + last) % items.len(),
        (None, true) => 0,
        (None, false) => last,
    };
    items.get(next)
}

fn cycle_team_harness(
    app: &mut AppState,
    role: TeamRole,
    forward: bool,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    match role {
        TeamRole::Orchestrator => {
            let harnesses = available_harnesses_for_app(app);
            let current = app.picker_driver();
            let at = harnesses.iter().position(|(key, _, _)| *key == current);
            if let Some((driver, _, _)) = cycled(&harnesses, at, forward) {
                choose_harness(app, driver, client, tx);
            }
        }
        TeamRole::Executor => {
            let choices = team_harness_choices(app);
            let current = app.picker_executor().driver;
            let at = choices.iter().position(|key| *key == current);
            if let Some(driver) = cycled(&choices, at, forward) {
                app.picker.executor = Some(TeamExecutor {
                    driver: driver.to_string(),
                    ..Default::default()
                });
            }
        }
    }
    request_team_models(app, client, tx);
}

pub(super) fn cycle_team_effort(app: &mut AppState, forward: bool) {
    let role = match selected_team_row(app) {
        Some(TeamPickerRow::Model(role) | TeamPickerRow::Effort(role)) => role,
        _ => return,
    };
    let Some(slug) = resolved_team_model(app, role) else {
        return;
    };
    let driver = team_driver(app, role);
    let Some(catalog) = app.catalog_for(&driver) else {
        return;
    };
    let levels = catalog.effort_levels_for(Some(&slug));
    let current = team_effort(app, role).unwrap_or_default();
    let effort = next_effort(&levels, &current, forward);
    set_team_model_and_effort(app, role, slug, effort);
}

/// Sets the model of a role and keeps its effort if the model has it. None is the default model.
fn set_team_model(app: &mut AppState, role: TeamRole, slug: Option<String>) {
    let Some(slug) = slug else {
        match role {
            TeamRole::Orchestrator => app.picker.model = None,
            TeamRole::Executor => {
                app.picker.executor = Some(TeamExecutor {
                    driver: app.picker_executor().driver,
                    ..Default::default()
                });
            }
        }
        return;
    };
    let driver = team_driver(app, role);
    let catalog = app.catalog_for(&driver).filter(|c| {
        let listed = |m: &ModelInfo| m.slug.eq_ignore_ascii_case(&slug);
        c.models.iter().any(listed)
    });
    let effort =
        catalog.and_then(|c| effort_of_model(&c, &slug, team_effort(app, role).as_deref()));
    set_team_model_and_effort(app, role, slug, effort);
}

fn set_team_model_and_effort(
    app: &mut AppState,
    role: TeamRole,
    slug: String,
    effort: Option<String>,
) {
    match role {
        TeamRole::Orchestrator => {
            let current = app.picker_model();
            let roles = is_orchestrator_slug(&slug).then(|| {
                normalized_orchestrator_config(app, &current.orchestrator.unwrap_or_default())
            });
            app.picker.model = Some(HarnessDefaultModel {
                model: slug,
                effort,
                speed: current.speed,
                orchestrator: roles,
            });
        }
        // A model belongs to a harness, so this one no longer follows the orchestrator.
        TeamRole::Executor => {
            app.picker.executor = Some(TeamExecutor {
                driver: team_driver(app, role),
                model: Some(slug),
                effort,
            });
        }
    }
}

/// Lists the models of the role that is selected, to choose one or type its name.
pub(super) fn list_team_models(app: &mut AppState) {
    let role = match selected_team_row(app) {
        Some(
            TeamPickerRow::Harness(role) | TeamPickerRow::Model(role) | TeamPickerRow::Effort(role),
        ) => role,
        _ => return,
    };
    app.picker.listing = Some(role);
    app.overlay_query.clear();
    app.overlay_selected = team_model_choices(app, role, "")
        .iter()
        .position(|c| team_model_is_current(app, role, c.slug.as_deref()))
        .unwrap_or(0);
}

/// Goes back from the list of models to the two roles.
pub(super) fn leave_team_models(app: &mut AppState) {
    let role = app.picker.listing.take();
    app.overlay_query.clear();
    app.overlay_selected = team_picker_rows(app)
        .iter()
        .position(|row| matches!(row, TeamPickerRow::Model(r) if Some(*r) == role))
        .unwrap_or(0);
}

/// Enter or a click on the Team tab.
pub(super) fn choose_team_row(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let Some(role) = app.picker.listing else {
        apply_team_picker(app, client, tx);
        return;
    };
    let typed = app.overlay_query.trim().to_string();
    match selected_team_row(app) {
        Some(TeamPickerRow::Choice(choice)) => set_team_model(app, role, choice.slug),
        // A model the harness did not list.
        _ if !typed.is_empty() => set_team_model(app, role, Some(typed)),
        _ => {}
    }
    leave_team_models(app);
}

pub(super) fn set_team_executor(app: &mut AppState, executor: Option<TeamExecutor>) {
    app.settings.team_executor = executor.and_then(TeamExecutor::normalized);
    let (value, _) = setting_value_display(app, SettingId::TeamExecutor);
    persist_settings_with_toast(app, "Team executor", &value);
}
