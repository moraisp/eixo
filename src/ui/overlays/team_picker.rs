//! The Team tab: harness, model and effort of the orchestrator and of its executor.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamPickerRow {
    /// Whether the session leads a team.
    Mode,
    Harness(TeamRole),
    Model(TeamRole),
    Effort(TeamRole),
    /// A row of the list of models.
    Choice(TeamModelChoice),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamModelChoice {
    /// None is the default model of the harness.
    pub slug: Option<String>,
    pub name: String,
}

/// Harnesses an executor can run on. The empty one is that of the orchestrator. The ACP registry
/// is left out: it also needs an agent.
pub fn team_harness_choices(app: &AppState) -> Vec<&'static str> {
    let others = available_harnesses_for_app(app)
        .into_iter()
        .map(|(key, _, _)| key)
        .filter(|key| *key != "acpRegistry");
    std::iter::once("").chain(others).collect()
}

/// The harness a role runs on.
pub fn team_driver(app: &AppState, role: TeamRole) -> String {
    let executor = app.picker_executor().driver;
    if role == TeamRole::Executor && !executor.is_empty() {
        return executor;
    }
    app.picker_driver().to_string()
}

/// The model of a role. None is a default that only the harness knows.
pub fn team_model(app: &AppState, role: TeamRole) -> Option<String> {
    match role {
        TeamRole::Orchestrator => Some(app.picker_model().model).filter(|m| !m.is_empty()),
        TeamRole::Executor => app.picker_executor().model,
    }
}

/// The model a role resolves to: explicit choice, else saved default, else catalog default.
pub fn resolved_team_model(app: &AppState, role: TeamRole) -> Option<String> {
    if let Some(slug) = team_model(app, role).filter(|m| !is_placeholder_model(m)) {
        return Some(slug);
    }
    let driver = team_driver(app, role);
    let acp = app.acp_agent_id.as_deref().filter(|_| driver == app.driver);
    if let Some(saved) = app
        .settings
        .default_model_for(&driver, acp)
        .filter(|d| !is_placeholder_model(&d.model))
        .filter(|d| role == TeamRole::Orchestrator || !is_orchestrator_slug(&d.model))
    {
        return Some(saved.model.clone());
    }
    if let Some(catalog) = app.catalog_for(&driver) {
        if let Some(def) = catalog.default_model() {
            if role == TeamRole::Orchestrator || !is_orchestrator_slug(&def.slug) {
                return Some(def.slug.clone());
            }
        }
        if let Some(first) = catalog
            .models
            .iter()
            .find(|m| !is_placeholder_model(&m.slug) && !is_orchestrator_slug(&m.slug))
        {
            return Some(first.slug.clone());
        }
    }
    if driver == app.driver {
        let slug = app.effective_model_slug();
        if !slug.is_empty() && (role == TeamRole::Orchestrator || !is_orchestrator_slug(&slug)) {
            return Some(slug);
        }
    }
    None
}

pub fn team_effort(app: &AppState, role: TeamRole) -> Option<String> {
    let wanted = match role {
        TeamRole::Orchestrator => app.picker_model().effort,
        TeamRole::Executor => app.picker_executor().effort,
    };
    let slug = resolved_team_model(app, role)?;
    let driver = team_driver(app, role);
    let Some(catalog) = app.catalog_for(&driver) else {
        return wanted;
    };
    let levels = catalog.effort_levels_for(Some(&slug));
    if levels.is_empty() {
        return None;
    }
    wanted
        .filter(|e| levels.iter().any(|l| l.eq_ignore_ascii_case(e)))
        .or_else(|| catalog.default_effort_for(Some(&slug)))
}

pub fn team_model_is_current(app: &AppState, role: TeamRole, slug: Option<&str>) -> bool {
    let current = resolved_team_model(app, role);
    match (current.as_deref(), slug) {
        (Some(a), Some(b)) => {
            a.eq_ignore_ascii_case(b) || (is_orchestrator_slug(a) && is_orchestrator_slug(b))
        }
        (a, b) => a == b,
    }
}

/// Models to choose from (only concrete models from the harness catalog).
pub fn team_model_choices(app: &AppState, role: TeamRole, query: &str) -> Vec<TeamModelChoice> {
    let query = query.trim().to_lowercase();
    let mut choices = Vec::new();
    let driver = team_driver(app, role);
    let Some(catalog) = app.catalog_for(&driver) else {
        return choices;
    };
    // Antigravity's own Orchestrator is a team by itself, so it cannot be an executor.
    if role == TeamRole::Orchestrator && catalog.has_orchestrator_models() {
        let roles = app.picker_model().orchestrator.unwrap_or_default();
        let (planner, ..) = catalog.resolved_orchestrator_config(&roles);
        let slug = catalog.resolve_orchestrator_slug(&planner);
        let name = team_model_name(app, &driver, &slug);
        if name.to_lowercase().contains(&query) {
            choices.push(TeamModelChoice {
                slug: Some(slug),
                name,
            });
        }
    }
    let models = catalog.models.iter().filter(|m| {
        !is_placeholder_model(&m.slug) && !is_orchestrator_slug(&m.slug) && model_matches(m, &query)
    });
    choices.extend(models.map(|m| TeamModelChoice {
        slug: Some(m.slug.clone()),
        name: model_label(m).to_string(),
    }));
    choices
}

pub fn team_picker_rows(app: &AppState) -> Vec<TeamPickerRow> {
    if let Some(role) = app.picker.listing {
        let choices = team_model_choices(app, role, &app.overlay_query);
        return choices.into_iter().map(TeamPickerRow::Choice).collect();
    }
    let of_role = |role| {
        [
            TeamPickerRow::Harness(role),
            TeamPickerRow::Model(role),
            TeamPickerRow::Effort(role),
        ]
    };
    let roles = [TeamRole::Orchestrator, TeamRole::Executor];
    std::iter::once(TeamPickerRow::Mode)
        .chain(roles.into_iter().flat_map(of_role))
        .collect()
}

pub fn team_model_name(app: &AppState, driver: &str, slug: &str) -> String {
    let Some(catalog) = app.catalog_for(driver) else {
        return slug.to_string();
    };
    if is_orchestrator_slug(slug) {
        let roles = app.picker_model().orchestrator.unwrap_or_default();
        let (planner, _, executor, _) = catalog.resolved_orchestrator_config(&roles);
        return format!(
            "Orchestrator ({}/{})",
            catalog.short_role_model_name(&planner),
            catalog.short_role_model_name(&executor)
        );
    }
    let mut models = catalog.models.iter();
    models
        .find(|m| m.slug.eq_ignore_ascii_case(slug))
        .map_or(slug, model_label)
        .to_string()
}

pub fn harness_name(driver: &str) -> &str {
    HARNESS_LIST
        .iter()
        .find(|(key, _, _)| *key == driver)
        .map_or(driver, |(_, name, _)| name)
}

pub fn team_executor_label(app: &AppState, executor: Option<&TeamExecutor>) -> String {
    let Some(executor) = executor else {
        let slug = app.effective_model_slug();
        if slug.is_empty() {
            return "Same harness".into();
        }
        let model = team_model_name(app, &app.driver, &slug);
        return format!("Same harness · {model}");
    };
    let harness = harness_short_label(&executor.driver);
    let resolved = executor
        .model
        .as_deref()
        .filter(|m| !is_placeholder_model(m))
        .map(String::from)
        .or_else(|| {
            app.settings
                .default_model_for(&executor.driver, None)
                .filter(|d| !is_placeholder_model(&d.model) && !is_orchestrator_slug(&d.model))
                .map(|d| d.model.clone())
        })
        .or_else(|| {
            app.catalog_for(&executor.driver)
                .and_then(|c| c.default_model())
                .filter(|m| !is_orchestrator_slug(&m.slug))
                .map(|m| m.slug.clone())
        })
        .or_else(|| {
            (executor.driver == app.driver)
                .then(|| app.effective_model_slug())
                .filter(|s| !s.is_empty() && !is_orchestrator_slug(s))
        });
    let Some(slug) = resolved else {
        return harness.to_string();
    };
    let model = team_model_name(app, &executor.driver, &slug);
    let effort = executor.effort.as_deref().or_else(|| {
        app.settings
            .default_model_for(&executor.driver, None)
            .filter(|d| d.model.eq_ignore_ascii_case(&slug))
            .and_then(|d| d.effort.as_deref())
    });
    match effort {
        Some(effort) => format!("{harness} · {model} · {effort}"),
        None => format!("{harness} · {model}"),
    }
}

/// Detail shown alongside an auto-selected harness default model.
fn default_model_detail(app: &AppState, driver: &str) -> String {
    let Some(saved) = app.settings.default_model_for(driver, None) else {
        return "harness default".into();
    };
    let model = team_model_name(app, driver, &saved.model);
    match saved.effort.as_deref() {
        Some(effort) => format!("★ {model} · {effort}"),
        None => format!("★ {model}"),
    }
}

fn role_label(role: TeamRole) -> &'static str {
    match role {
        TeamRole::Orchestrator => "Orchestrator",
        TeamRole::Executor => "Executor",
    }
}

/// A line of the form: only rows can be selected.
#[derive(Clone, Copy)]
enum FormLine {
    Role(TeamRole),
    Gap,
    Row(usize),
}

const FORM: [FormLine; 11] = [
    FormLine::Row(0),
    FormLine::Gap,
    FormLine::Role(TeamRole::Orchestrator),
    FormLine::Row(1),
    FormLine::Row(2),
    FormLine::Row(3),
    FormLine::Gap,
    FormLine::Role(TeamRole::Executor),
    FormLine::Row(4),
    FormLine::Row(5),
    FormLine::Row(6),
];

pub(super) fn render_team_picker(
    frame: &mut Frame,
    full: Rect,
    app: &AppState,
    kitty_enabled: bool,
) -> OverlayLayout {
    let t = &app.theme;
    let rows = team_picker_rows(app);
    let mut hits = Vec::new();
    let mut media = Vec::new();
    let (title, placeholder, row_count) = match app.picker.listing {
        Some(TeamRole::Orchestrator) => ("Orchestrator Model", "Filter models…", rows.len()),
        Some(TeamRole::Executor) => ("Executor Model", "Filter models…", rows.len()),
        None => ("Team", "Type to find a model…", FORM.len()),
    };
    let shell = render_picker_shell(
        frame,
        full,
        app,
        PickerShell {
            tab: PickerTab::Team,
            title,
            badge: picker_badge(app, None),
            border_color: t.cyan,
            placeholder,
            row_count,
        },
        &mut hits,
    );
    let body = shell.body;
    let selected = app.overlay_selected.min(rows.len().saturating_sub(1));
    let (start, end) = if let Some(role) = app.picker.listing {
        let (start, end) = window_slice(rows.len(), selected, body.height as usize);
        push_list_row_hits(&mut hits, body, start, end);
        if rows.is_empty() {
            render_modal_empty(frame, body, "No matching models (Enter uses this name)", t);
        }
        for (offset, row) in rows[start..end].iter().enumerate() {
            let area = Rect {
                y: body.y + offset as u16,
                height: 1,
                ..body
            };
            if let TeamPickerRow::Choice(choice) = row {
                render_choice(frame, area, app, role, choice, start + offset == selected);
            }
        }
        (start, end)
    } else {
        let line_of = |row: usize| {
            FORM.iter()
                .position(|l| matches!(l, FormLine::Row(i) if *i == row))
        };
        let at = line_of(selected).unwrap_or(0);
        let (start, end) = window_slice(FORM.len(), at, body.height as usize);
        for (offset, line) in FORM[start..end].iter().enumerate() {
            let area = Rect {
                y: body.y + offset as u16,
                height: 1,
                ..body
            };
            match *line {
                FormLine::Gap => {}
                FormLine::Role(role) => frame.render_widget(
                    Paragraph::new(Span::styled(
                        format!("  {}", role_label(role)),
                        Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                    )),
                    area,
                ),
                FormLine::Row(idx) => {
                    push_clamped_hit(&mut hits, body, area, UiHit::OverlayItem(idx));
                    let is_sel = idx == selected;
                    let icon = (kitty_enabled, &mut media);
                    render_form_row(frame, area, app, &rows[idx], (idx, is_sel), icon, &mut hits);
                }
            }
        }
        (0, rows.len())
    };

    if let Some(foot) = shell.footer {
        render_team_footer(frame, foot, app, &rows, (selected, start, end), &mut hits);
    }
    OverlayLayout {
        modal: shell.modal,
        hits,
        media,
    }
}

fn render_choice(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    role: TeamRole,
    choice: &TeamModelChoice,
    is_sel: bool,
) {
    let t = &app.theme;
    let is_current = team_model_is_current(app, role, choice.slug.as_deref());
    let chrome = modal_row_chrome(is_sel, is_current, t.cyan, t);
    let on_row = |fg: Color| Style::default().fg(fg).bg(chrome.bg);
    let name_style = match (is_sel, is_current) {
        (true, _) => on_row(t.fg_bright).add_modifier(Modifier::BOLD),
        (false, true) => on_row(t.fg_bright),
        (false, false) => on_row(t.fg),
    };
    let mark = if is_current { "● " } else { "  " };
    let width = (area.width as usize).saturating_sub(2 + mark.width());
    let name = truncate_display(&choice.name, width);
    let detail_w = width.saturating_sub(name.width() + 2);
    let mut spans = vec![
        chrome.rail.clone(),
        Span::styled(mark, on_row(t.green).add_modifier(Modifier::BOLD)),
        Span::styled(name, name_style),
    ];
    if choice.slug.is_none() {
        let detail = default_model_detail(app, &team_driver(app, role));
        spans.push(Span::styled("  ", chrome.bg_style));
        spans.push(Span::styled(
            truncate_display(&detail, detail_w),
            on_row(t.muted),
        ));
    }
    let spans = highlight_modal_spans(spans, 2, &app.overlay_query, t);
    render_padded_row(frame, area, spans, chrome.bg);
}

fn render_form_row(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    row: &TeamPickerRow,
    (idx, is_sel): (usize, bool),
    (kitty_enabled, media): (bool, &mut Vec<VisibleMediaSlot>),
    hits: &mut Vec<HitRegion>,
) {
    let t = &app.theme;
    let chrome = modal_row_chrome(is_sel, false, t.cyan, t);
    let on_row = |fg: Color| Style::default().fg(fg).bg(chrome.bg);
    let label_style = if is_sel {
        on_row(t.fg_bright).add_modifier(Modifier::BOLD)
    } else {
        on_row(t.fg)
    };
    let label = match row {
        TeamPickerRow::Mode => "Team mode  ",
        TeamPickerRow::Harness(_) => "  Harness  ",
        TeamPickerRow::Model(_) => "  Model    ",
        TeamPickerRow::Effort(_) => "  Effort   ",
        TeamPickerRow::Choice(_) => return,
    };
    let mut spans = vec![chrome.rail.clone(), Span::styled(label, label_style)];
    let mut used = 2 + label.width();
    let row_w = area.width as usize;
    // The value to change, if there is one, and what there is to say about it.
    let (value, detail, color) = match row {
        TeamPickerRow::Mode => {
            let on = app.picker.team_on.unwrap_or(app.team.on);
            let (value, color) = if on {
                ("on", t.green)
            } else {
                ("off", t.muted)
            };
            let detail = "delegates to executors";
            (Some(value.to_string()), detail.to_string(), color)
        }
        TeamPickerRow::Harness(role) => {
            let driver = team_driver(app, *role);
            let icon_w = harness_icon_slot_width(kitty_enabled);
            spans.push(render_harness_icon_span(
                &driver,
                area.y,
                area.x + used as u16,
                icon_w,
                row_w.saturating_sub(used),
                HarnessIconMode::Inline1Row,
                kitty_enabled,
                is_sel,
                chrome.bg,
                t,
                media,
            ));
            spans.push(Span::styled(" ", chrome.bg_style));
            used += icon_w + 1;
            let follows = *role == TeamRole::Executor && app.picker_executor().driver.is_empty();
            let name = if follows {
                "Same as orchestrator"
            } else {
                harness_name(&driver)
            };
            (Some(name.to_string()), String::new(), t.cyan)
        }
        TeamPickerRow::Model(role) => {
            let driver = team_driver(app, *role);
            let explicit = team_model(app, *role);
            match resolved_team_model(app, *role) {
                Some(slug) => {
                    let name = team_model_name(app, &driver, &slug);
                    let detail = if explicit.is_none() {
                        default_model_detail(app, &driver)
                    } else {
                        String::new()
                    };
                    (Some(name), detail, t.cyan)
                }
                None => {
                    let detail = if app.harness_models_loading.contains(&driver) {
                        "loading…".into()
                    } else {
                        "pick a model".into()
                    };
                    (None, detail, t.muted)
                }
            }
        }
        TeamPickerRow::Effort(role) => match team_effort(app, *role) {
            Some(effort) => (Some(effort), String::new(), t.magenta),
            None if resolved_team_model(app, *role).is_none() => (None, String::new(), t.muted),
            None => (None, "none for this model".into(), t.muted),
        },
        TeamPickerRow::Choice(_) => return,
    };
    if let Some(value) = value {
        let value = truncate_display(&value, row_w.saturating_sub(used + 4));
        let pill = format!("‹ {value} ›");
        let pill_w = pill.width();
        let pill_area = Rect {
            x: area.x + used as u16,
            width: pill_w as u16,
            ..area
        };
        push_clamped_hit(hits, area, pill_area, UiHit::OverlayCycleTeamRow(idx));
        spans.push(Span::styled(
            pill,
            on_row(color).add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
        ));
        spans.push(Span::styled("  ", chrome.bg_style));
        used += pill_w + 2;
    }
    spans.push(Span::styled(
        truncate_display(&detail, row_w.saturating_sub(used)),
        on_row(t.muted),
    ));
    let spans = highlight_modal_spans(spans, 2, &app.overlay_query, t);
    render_padded_row(frame, area, spans, chrome.bg);
}

fn render_team_footer(
    frame: &mut Frame,
    foot: Rect,
    app: &AppState,
    rows: &[TeamPickerRow],
    (selected, start, end): (usize, usize, usize),
    hits: &mut Vec<HitRegion>,
) {
    let t = &app.theme;
    let line = Rect { height: 1, ..foot };
    // In the list, a row is chosen first.
    let done = if app.picker.listing.is_none() {
        " Apply "
    } else {
        ""
    };
    let done_w = done.width() as u16;
    let status_w = foot.width.saturating_sub(done_w + 1);
    let role = match rows.get(selected) {
        Some(
            TeamPickerRow::Harness(role) | TeamPickerRow::Model(role) | TeamPickerRow::Effort(role),
        ) => Some(*role),
        _ => app.picker.listing,
    };
    let driver = role.map(|role| team_driver(app, role)).unwrap_or_default();
    let status = if app.harness_models_loading.contains(&driver) {
        "Loading models…".into()
    } else if let Some(Err(e)) = app.harness_models.get(&driver) {
        format!("No model list: {e}")
    } else {
        "Applied when closed".into()
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            format!(
                " {}",
                truncate_display(&status, (status_w as usize).saturating_sub(2))
            ),
            Style::default().fg(t.fg_soft),
        )),
        Rect {
            width: status_w,
            ..line
        },
    );
    let done_area = Rect {
        x: foot.x + status_w,
        width: done_w,
        ..line
    }
    .intersection(foot);
    if done_w > 0 {
        push_clamped_hit(hits, foot, done_area, UiHit::OverlayApplyPicker);
    }
    frame.render_widget(
        Paragraph::new(Span::styled(
            done,
            Style::default()
                .fg(t.contrast_fg(t.green))
                .bg(t.green)
                .add_modifier(Modifier::BOLD),
        )),
        done_area,
    );
    if foot.height > 1 {
        let narrow = foot.width < 52;
        let hint = match rows.get(selected) {
            Some(TeamPickerRow::Choice(_)) | None if narrow => " Tab · Enter · Esc back",
            Some(_) if narrow => " Tab · ←/→ · Enter · Esc",
            Some(TeamPickerRow::Mode) => " Tab · ←/→ on or off · Enter apply · Esc",
            Some(TeamPickerRow::Harness(_)) => " Tab · ←/→ harness · Enter apply · Esc",
            Some(TeamPickerRow::Model(_)) => " Tab · ←/→ model · Enter apply · Esc",
            Some(TeamPickerRow::Effort(_)) => " Tab · ←/→ effort · Enter apply · Esc",
            _ => " Tab · ↑/↓ · Enter choose · Esc back",
        };
        render_modal_footer_hint(
            frame,
            Rect {
                y: foot.y + 1,
                ..line
            },
            hint,
            ModalScrollPos::from_window(selected, rows.len(), start, end),
            t,
        );
    }
}
