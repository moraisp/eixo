//! Choosing model, effort, speed and modes.

use super::*;
use crate::setup::find_executable;

/// The harness if nobody says which: the first one in the list that is there. Looks only for files,
/// since this runs before the first frame.
pub fn default_driver() -> String {
    first_installed(
        |program| find_executable(program).is_some(),
        has_cursor_key(),
    )
    .into()
}

/// Cursor needs no program, but a key: from the environment, or from `/login`.
fn has_cursor_key() -> bool {
    // As the daemon calls it, see `providerCredentialSecretFilename`.
    let file = "runtime/userdata/secrets/provider-auth-\
                02a8ae355046b982b21f46e0b092be604758b64fa8ae971800289f628c780a54.bin";
    let is_set = |name| std::env::var(name).is_ok_and(|key| !key.trim().is_empty());
    is_set("CURSOR_API_KEY")
        || is_set("CURSOR_AUTH_TOKEN")
        || default_data_dir().join(file).is_file()
}

fn driver_is_available(
    driver: &str,
    has_program: impl Fn(&str) -> bool,
    has_cursor_key: bool,
) -> bool {
    match driver {
        "antigravity" => has_program("agy"),
        "claudeAgent" => has_program("claude"),
        "cursor" => has_cursor_key,
        "kiro" => has_program("kiro-cli") || has_program("kiro"),
        // This one starts other agents, and nobody said which.
        "acpRegistry" => false,
        name => has_program(name),
    }
}

fn first_installed(has_program: impl Fn(&str) -> bool, has_cursor_key: bool) -> &'static str {
    let mut drivers = HARNESS_LIST.iter().map(|(driver, _, _)| *driver);
    drivers
        .find(|d| driver_is_available(d, &has_program, has_cursor_key))
        .unwrap_or("claudeAgent")
}

/// Whether a saved `LastConfig`'s harness is known and currently available to run.
pub(super) fn is_last_config_driver_available(cfg: &LastConfig) -> bool {
    last_config_driver_available(
        cfg,
        |program| find_executable(program).is_some(),
        has_cursor_key(),
    )
}

pub(super) fn last_config_driver_available(
    cfg: &LastConfig,
    has_program: impl Fn(&str) -> bool,
    has_cursor_key: bool,
) -> bool {
    if !HARNESS_LIST.iter().any(|(d, _, _)| *d == cfg.driver) {
        return false;
    }
    if cfg.driver == "acpRegistry" {
        return cfg.acp_agent_id.is_some();
    }
    driver_is_available(&cfg.driver, has_program, has_cursor_key)
}

pub(super) fn send_model_select(
    sid: String,
    model: Option<String>,
    effort: Option<String>,
    speed: Option<String>,
    show_toast: bool,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    send_model_select_full(
        sid, model, effort, speed, None, show_toast, None, client, tx,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn send_model_select_full(
    sid: String,
    model: Option<String>,
    effort: Option<String>,
    speed: Option<String>,
    orchestrator: Option<OrchestratorConfig>,
    show_toast: bool,
    toast_override: Option<String>,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if sid.is_empty() {
        return;
    }
    let c = client.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let mut params = json!({ "sessionId": sid });
        if let Some(m) = model {
            params["model"] = Value::String(m);
        }
        if let Some(e) = effort {
            params["effort"] = Value::String(e);
        }
        if let Some(s) = speed {
            params["speed"] = Value::String(s);
        }
        if let Some(orch) = orchestrator {
            if let Ok(v) = serde_json::to_value(orch) {
                params["orchestrator"] = v;
            }
        }
        match c.call("model.select", Some(params)).await {
            Ok(v) => {
                let _ = txc.send(InternalMsg::ModelUpdated {
                    session_id: sid,
                    value: v,
                    show_toast,
                    toast_override,
                });
            }
            Err(e) => {
                let _ = txc.send(InternalMsg::Toast(format!("model.select failed: {e}")));
            }
        }
    });
}

pub(super) fn cycle_effort(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.is_orchestrator() {
        app.set_toast("Orchestrator effort is configured per role in Model Picker (Alt+M)");
        return;
    }
    let levels = app.effort_levels_for_model(Some(&app.model));
    if levels.is_empty() {
        app.set_toast("Current model has no reasoning effort options");
        return;
    }
    let cur = app
        .effort
        .as_deref()
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .or_else(|| app.default_effort_for_model(Some(&app.model)))
        .unwrap_or_else(|| "medium".into());
    let next_idx = levels
        .iter()
        .position(|l| l.eq_ignore_ascii_case(&cur))
        .map(|i| (i + 1) % levels.len())
        .unwrap_or(0);
    let next = levels[next_idx].clone();
    app.effort = Some(next.clone());
    send_model_select(
        app.session_id.clone(),
        None,
        Some(next),
        None,
        false,
        client,
        tx,
    );
}

fn next_speed(choices: &[&str], current: Option<&str>) -> Option<String> {
    let next = match choices.iter().position(|&s| Some(s) == current) {
        Some(i) => choices.get(i + 1).copied().unwrap_or("off"),
        None => *choices.first()?,
    };
    Some(next.into())
}

pub(super) fn cycle_speed(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let slug = app.effective_model_slug();
    let choices = app.catalog().speed_choices(&slug);
    let Some(next) = next_speed(choices, app.speed.as_deref()) else {
        app.set_toast("Fast mode is unavailable for this model");
        return;
    };
    apply_speed(app, next, client, tx);
}

/// A click on the lit bolt always turns acceleration off, even when there is another tier.
pub(super) fn toggle_fast(app: &mut AppState, client: &BridgeClient, tx: &Tx) {
    if matches!(app.speed.as_deref(), Some("fast" | "ultrafast")) {
        apply_speed(app, "off".into(), client, tx);
    } else {
        cycle_speed(app, client, tx);
    }
}

fn apply_speed(app: &mut AppState, next: String, client: &BridgeClient, tx: &Tx) {
    app.speed = (next != "off").then(|| next.clone());
    send_model_select(
        app.session_id.clone(),
        None,
        None,
        Some(next),
        false,
        client,
        tx,
    );
}

pub(super) fn selected_picker_row(app: &AppState) -> Option<ModelPickerRow> {
    model_picker_rows(app).get(app.overlay_selected).cloned()
}

pub(super) fn normalized_orchestrator_config(
    app: &AppState,
    cfg: &OrchestratorConfig,
) -> OrchestratorConfig {
    let (p_slug, p_eff, e_slug, e_eff) = app.picker_catalog().resolved_orchestrator_config(cfg);
    OrchestratorConfig {
        planner_model: Some(p_slug),
        planner_effort: p_eff,
        executor_model: Some(e_slug),
        executor_effort: e_eff,
    }
}

pub(super) fn selected_picker_model_slug(app: &AppState) -> Option<String> {
    Some(selected_picker_row(app)?.slug().to_string())
}

pub(super) fn sync_picker_effort_for_selected(app: &mut AppState) {
    match selected_picker_row(app) {
        Some(ModelPickerRow::Orchestrator { .. }) => {
            let norm = normalized_orchestrator_config(app, &app.picker_orchestrator);
            app.picker_effort = norm.planner_effort.clone();
            app.picker_orchestrator = norm;
            return;
        }
        Some(ModelPickerRow::OrchestratorExecutor { .. }) => {
            let norm = normalized_orchestrator_config(app, &app.picker_orchestrator);
            app.picker_effort = norm.executor_effort.clone();
            app.picker_orchestrator = norm;
            return;
        }
        _ => {}
    }
    let slug = selected_picker_model_slug(app);
    let levels = app.picker_catalog().effort_levels_for(slug.as_deref());
    if levels.is_empty() {
        app.picker_effort = None;
        return;
    }
    if let Some(cur) = app.picker_effort.as_deref() {
        if let Some(matched) = levels.iter().find(|l| l.eq_ignore_ascii_case(cur)) {
            app.picker_effort = Some(matched.clone());
            return;
        }
    }
    let current = app.picker_model();
    if slug.as_deref() == Some(current.model.as_str()) {
        if let Some(cur) = current.effort.as_deref() {
            if let Some(matched) = levels.iter().find(|l| l.eq_ignore_ascii_case(cur)) {
                app.picker_effort = Some(matched.clone());
                return;
            }
        }
    }
    app.picker_effort = app.picker_catalog().default_effort_for(slug.as_deref());
}

pub(super) fn open_model_picker(app: &mut AppState) {
    app.overlay = Overlay::Picker(PickerTab::Model);
    app.overlay_query.clear();
    app.overlay_data = Value::Null;
    let current = app.picker_model();
    let roles = current.orchestrator.unwrap_or_default();
    app.picker_orchestrator = normalized_orchestrator_config(app, &roles);
    let rows = model_picker_rows(app);
    app.overlay_selected = if is_orchestrator_slug(&current.model) {
        rows.iter()
            .position(|r| matches!(r, ModelPickerRow::Orchestrator { .. }))
            .unwrap_or(0)
    } else {
        rows.iter()
            .position(|r| matches!(r, ModelPickerRow::Model { slug, .. } if slug.eq_ignore_ascii_case(&current.model)))
            .unwrap_or(0)
    };
    app.picker_effort = current.effort;
    app.picker_speed = current.speed;
    sync_picker_effort_for_selected(app);
}

pub(super) fn cycle_picker_orchestrator_model(app: &mut AppState, is_planner: bool, forward: bool) {
    let candidates = if is_planner {
        app.picker_catalog().orchestrator_planner_candidates()
    } else {
        app.picker_catalog().orchestrator_executor_candidates()
    };
    if candidates.is_empty() {
        return;
    }
    let (cur_p, cur_p_eff, cur_e, cur_e_eff) = app
        .picker_catalog()
        .resolved_orchestrator_config(&app.picker_orchestrator);
    let cur_slug = if is_planner { &cur_p } else { &cur_e };
    let next_idx = candidates
        .iter()
        .position(|(s, _)| s.eq_ignore_ascii_case(cur_slug))
        .map(|i| {
            if forward {
                (i + 1) % candidates.len()
            } else {
                (i + candidates.len() - 1) % candidates.len()
            }
        })
        .unwrap_or(0);
    let next_slug = candidates[next_idx].0.clone();
    let levels = app.picker_catalog().effort_levels_for(Some(&next_slug));
    let cur_eff = if is_planner { cur_p_eff } else { cur_e_eff };
    let next_eff = if levels.is_empty() {
        None
    } else {
        cur_eff
            .as_deref()
            .and_then(|e| levels.iter().find(|l| l.eq_ignore_ascii_case(e)).cloned())
            .or_else(|| app.picker_catalog().default_effort_for(Some(&next_slug)))
    };
    if is_planner {
        app.picker_orchestrator.planner_model = Some(next_slug);
        app.picker_orchestrator.planner_effort = next_eff.clone();
    } else {
        app.picker_orchestrator.executor_model = Some(next_slug);
        app.picker_orchestrator.executor_effort = next_eff.clone();
    }
    app.picker_effort = next_eff;
}

/// The next of `levels` after `current`, or the first.
pub(super) fn next_effort(levels: &[String], current: &str, forward: bool) -> Option<String> {
    let step = if forward { 1 } else { levels.len().max(1) - 1 };
    let at = levels.iter().position(|l| l.eq_ignore_ascii_case(current));
    let next = at.map_or(0, |i| (i + step) % levels.len());
    levels.get(next).cloned()
}

pub(super) fn cycle_picker_effort(app: &mut AppState, forward: bool) {
    match app.overlay {
        Overlay::Picker(PickerTab::Harness) => return,
        Overlay::Picker(PickerTab::Team) => return cycle_team_effort(app, forward),
        _ => {}
    }
    match selected_picker_row(app) {
        Some(ModelPickerRow::Orchestrator { .. }) => {
            let (p_slug, p_eff, _, _) = app
                .picker_catalog()
                .resolved_orchestrator_config(&app.picker_orchestrator);
            let levels = app.picker_catalog().effort_levels_for(Some(&p_slug));
            if levels.is_empty() {
                app.picker_orchestrator.planner_effort = None;
                app.picker_effort = None;
                return;
            }
            let cur = p_eff.unwrap_or_default();
            let Some(val) = next_effort(&levels, &cur, forward) else {
                return;
            };
            app.picker_orchestrator.planner_model = Some(p_slug);
            app.picker_orchestrator.planner_effort = Some(val.clone());
            app.picker_effort = Some(val);
            return;
        }
        Some(ModelPickerRow::OrchestratorExecutor { .. }) => {
            let (_, _, e_slug, e_eff) = app
                .picker_catalog()
                .resolved_orchestrator_config(&app.picker_orchestrator);
            let levels = app.picker_catalog().effort_levels_for(Some(&e_slug));
            if levels.is_empty() {
                app.picker_orchestrator.executor_effort = None;
                app.picker_effort = None;
                return;
            }
            let cur = e_eff.unwrap_or_default();
            let Some(val) = next_effort(&levels, &cur, forward) else {
                return;
            };
            app.picker_orchestrator.executor_model = Some(e_slug);
            app.picker_orchestrator.executor_effort = Some(val.clone());
            app.picker_effort = Some(val);
            return;
        }
        _ => {}
    }
    let slug = selected_picker_model_slug(app);
    let levels = app.picker_catalog().effort_levels_for(slug.as_deref());
    if levels.is_empty() {
        app.picker_effort = None;
        return;
    }
    let current = app.picker_model();
    let of_current = slug
        .as_deref()
        .filter(|s| s.eq_ignore_ascii_case(&current.model))
        .and(current.effort);
    let cur = app
        .picker_effort
        .clone()
        .or(of_current)
        .or_else(|| app.picker_catalog().default_effort_for(slug.as_deref()))
        .unwrap_or_default();
    app.picker_effort = next_effort(&levels, &cur, forward);
}

pub(super) fn cycle_picker_speed(app: &mut AppState) {
    let Some(slug) = selected_picker_model_slug(app) else {
        return;
    };
    let choices = app.picker_catalog().speed_choices(&slug);
    if let Some(next) = next_speed(choices, app.picker_speed.as_deref()) {
        app.picker_speed = Some(next);
    }
}

/// The model that is highlighted, or the one typed if none matches.
pub(super) fn resolve_picker_target(app: &AppState) -> Option<HarnessDefaultModel> {
    let selected = selected_picker_row(app);
    let typed = app.overlay_query.trim();
    let model = match &selected {
        Some(row) => row.slug().to_owned(),
        None if !typed.is_empty() => typed.to_owned(),
        None => return None,
    };
    let choices = app.picker_catalog().speed_choices(&model);
    let speed = app.picker_speed.as_deref().and_then(|speed| {
        if choices.is_empty() {
            None
        } else if choices.contains(&speed) {
            Some(speed.to_owned())
        } else {
            Some("off".into())
        }
    });
    if matches!(
        selected,
        Some(ModelPickerRow::Orchestrator { .. } | ModelPickerRow::OrchestratorExecutor { .. })
    ) {
        return Some(HarnessDefaultModel {
            model,
            effort: None,
            speed,
            orchestrator: Some(normalized_orchestrator_config(
                app,
                &app.picker_orchestrator,
            )),
        });
    }
    let effort = app.picker_effort.as_deref();
    Some(HarnessDefaultModel {
        effort: effort_of_model(&app.picker_catalog(), &model, effort),
        model,
        speed,
        orchestrator: None,
    })
}

pub(super) fn normalize_speed_label(speed: Option<&str>) -> &str {
    match speed.map(str::trim) {
        None | Some("") | Some("off") | Some("normal") | Some("default") => "normal",
        Some(s) => s,
    }
}

/// `wanted` if the model has that effort, or its default.
pub(super) fn effort_of_model(
    catalog: &ModelCatalog<'_>,
    slug: &str,
    wanted: Option<&str>,
) -> Option<String> {
    let levels = catalog.effort_levels_for(Some(slug));
    if levels.is_empty() {
        return None;
    }
    wanted
        .and_then(|cur| levels.iter().find(|l| l.eq_ignore_ascii_case(cur)).cloned())
        .or_else(|| catalog.default_effort_for(Some(slug)))
}

pub(super) fn same_model_choice(
    catalog: &ModelCatalog<'_>,
    a: &HarnessDefaultModel,
    b: &HarnessDefaultModel,
) -> bool {
    let speed =
        |c: &HarnessDefaultModel| normalize_speed_label(c.speed.as_deref()).to_ascii_lowercase();
    let roles = |c: &HarnessDefaultModel| {
        catalog.resolved_orchestrator_config(&c.orchestrator.clone().unwrap_or_default())
    };
    let effort = |c: &HarnessDefaultModel| effort_of_model(catalog, &c.model, c.effort.as_deref());
    let same = if is_orchestrator_slug(&a.model) && is_orchestrator_slug(&b.model) {
        roles(a) == roles(b)
    } else {
        a.model.eq_ignore_ascii_case(&b.model) && effort(a) == effort(b)
    };
    same && speed(a) == speed(b)
}

/// Whether the highlighted model differs from the one the session would have. A typed name counts
/// only once it is confirmed with Enter.
pub(super) fn model_picker_has_changes(app: &AppState) -> bool {
    let loading_session = app.session_state == SessionState::Opening && !app.picker_switches();
    if loading_session || selected_picker_row(app).is_none() {
        return false;
    }
    let current = app.picker_model();
    if current.model.is_empty() && app.overlay_selected == 0 {
        return false;
    }
    resolve_picker_target(app)
        .is_some_and(|target| !same_model_choice(&app.picker_catalog(), &target, &current))
}

pub(super) fn apply_model_picker_selection(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let chosen = resolve_picker_target(app);
    let disambiguating = app.overlay_data.get("ambiguousModels").is_some();
    let leave_team = chosen.is_some() && !disambiguating;
    if let Some(chosen) = chosen {
        app.picker.model = Some(chosen);
    }
    apply_model_picker(app, leave_team, client, tx);
}

/// Changes the model of the session.
pub(super) fn select_model(
    app: &mut AppState,
    chosen: HarnessDefaultModel,
    toast: Option<String>,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if let Some(ref cfg) = chosen.orchestrator {
        app.orchestrator = cfg.clone();
        app.effort = None;
    }
    send_model_select_full(
        app.session_id.clone(),
        Some(chosen.model),
        chosen.effort,
        chosen.speed,
        chosen.orchestrator,
        true,
        toast,
        client,
        tx,
    );
}

pub(super) fn format_harness_default_toast(app: &AppState, cfg: &HarnessDefaultModel) -> String {
    let named = !app.display_name.trim().is_empty() && app.display_name != "Connecting...";
    let harness_label = if app.picker_switches() {
        harness_name(app.picker_driver())
    } else if named {
        app.display_name.as_str()
    } else {
        app.driver.as_str()
    };
    let mut model_desc = if app.picker_driver() == "antigravity" && is_orchestrator_slug(&cfg.model)
    {
        if let Some(ref orch) = cfg.orchestrator {
            let (p, _, e, _) = app.picker_catalog().resolved_orchestrator_config(orch);
            format!(
                "Orchestrator ({}/{})",
                app.picker_catalog().short_role_model_name(&p),
                app.picker_catalog().short_role_model_name(&e)
            )
        } else {
            "Orchestrator".to_string()
        }
    } else {
        app.picker_catalog().model_display_name(&cfg.model)
    };
    if let Some(ref eff) = cfg.effort {
        model_desc.push_str(&format!(" · {eff}"));
    }
    if let Some(ref spd) = cfg.speed {
        model_desc.push_str(&format!(" · {spd}"));
    }
    format!("Default for {harness_label} → {model_desc}")
}

pub(super) fn set_default_and_apply_model_picker_selection(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if !picker_can_apply(app) {
        return;
    }
    let Some(chosen) = resolve_picker_target(app) else {
        app.set_toast("Select a model to set as default");
        return;
    };
    let driver = app.picker_driver().to_string();
    let agent = app.acp_agent_id.clone().filter(|_| !app.picker_switches());
    let Some(saved) = app
        .settings
        .set_default_model(&driver, agent.as_deref(), chosen.clone())
    else {
        app.set_toast("Select a model to set as default");
        return;
    };
    let toast = match app.save_settings() {
        Ok(()) => format_harness_default_toast(app, &saved),
        Err(e) => format!("Default set (save failed: {e})"),
    };
    let disambiguating = app.overlay_data.get("ambiguousModels").is_some();
    app.picker.model = Some(chosen);
    if !disambiguating {
        app.picker.team_on = Some(false);
    }
    close_picker(app, Some(toast), client, tx);
}

#[cfg(test)]
mod tests {
    use super::first_installed;

    #[test]
    fn the_default_harness_is_one_that_is_installed() {
        let first = |programs: &[&str], key| first_installed(|p| programs.contains(&p), key);
        assert_eq!(first(&["codex", "claude"], true), "claudeAgent");
        assert_eq!(first(&["agy", "claude"], false), "antigravity");
        assert_eq!(first(&["opencode"], true), "cursor");
        assert_eq!(first(&["opencode"], false), "opencode");
        // Nothing is there: the message says what to install.
        assert_eq!(first(&[], false), "claudeAgent");
    }
}
