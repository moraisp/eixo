//! The model picker.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPickerRow {
    pub slug: String,
    pub name: String,
    pub is_default: bool,
}

impl ModelPickerRow {
    pub fn slug(&self) -> &str {
        &self.slug
    }
}

/// Fixed planner → executor pairing exposed by Antigravity ACP Orchestrator presets.
pub fn antigravity_orchestrator_preset_hint(driver: &str, slug: &str) -> Option<&'static str> {
    if driver != "antigravity" {
        return None;
    }
    match slug.to_ascii_lowercase().as_str() {
        "gemini-pro-orchestrator-neon" => Some("Neon → Helium"),
        "gemini-pro-orchestrator" => Some("Carbon → Helium"),
        "gemini-pro-orchestrator-argon" => Some("Argon → Helium"),
        _ => None,
    }
}

/// Use the text presentation of the bolt so the terminal can apply the theme color. It is drawn two
/// columns wide, over the space after it.
pub fn speed_badge(
    choices: &[&str],
    speed: Option<&str>,
    labeled: bool,
    t: &Theme,
) -> Option<Span<'static>> {
    let first = choices.first()?;
    let active = speed.filter(|s| choices.contains(s));
    let (icon, color) = if active.is_some() {
        ("⚡\u{fe0e}", t.yellow)
    } else {
        ("⚡\u{fe0e}\u{338}", t.muted)
    };
    let label = match (labeled, active) {
        (true, Some("ultrafast")) => "  Ultrafast",
        (true, Some(_)) => "  Fast on",
        (true, None) if *first == "ultrafast" => "  Ultra off",
        (true, None) => "  Fast off",
        (false, Some("ultrafast")) => "  ultra",
        (false, _) => " ",
    };
    Some(Span::styled(
        format!("{icon}{label}"),
        Style::default().fg(color).add_modifier(Modifier::BOLD),
    ))
}

/// Whether a model has the lowercase text `query` in one of its names.
pub(super) fn model_matches(m: &ModelInfo, query: &str) -> bool {
    [&m.slug, &m.name]
        .into_iter()
        .chain(&m.short_name)
        .any(|name| name.to_lowercase().contains(query))
}

pub(super) fn model_label(m: &ModelInfo) -> &str {
    if m.name.trim().is_empty() {
        &m.slug
    } else {
        &m.name
    }
}

pub fn model_picker_rows(app: &AppState) -> Vec<ModelPickerRow> {
    let q = app.overlay_query.trim().to_lowercase();
    if q.is_empty() {
        if let Some(arr) = app
            .overlay_data
            .get("ambiguousModels")
            .and_then(|v| v.as_array())
        {
            let amb: Vec<ModelPickerRow> = arr
                .iter()
                .filter_map(|v| {
                    let slug = v.get("slug")?.as_str()?.to_string();
                    let name = v
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or(&slug)
                        .to_string();
                    Some(ModelPickerRow {
                        slug,
                        name,
                        is_default: false,
                    })
                })
                .collect();
            if !amb.is_empty() {
                return amb;
            }
        }
    }

    let catalog = app.picker_catalog();
    catalog
        .models
        .iter()
        .filter(|m| !is_placeholder_model(&m.slug) && model_matches(m, &q))
        .map(|m| ModelPickerRow {
            slug: m.slug.clone(),
            name: m.name.clone(),
            is_default: m.is_default,
        })
        .collect()
}

pub(super) fn render_model_picker(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let rows = model_picker_rows(app);
    let catalog = app.picker_catalog();
    let title = if app.overlay_data.get("ambiguousModels").is_some() && app.overlay_query.is_empty()
    {
        "Disambiguate Model"
    } else {
        "Model Picker"
    };
    let badge = if app.overlay_query.trim().is_empty() {
        picker_badge(app, Some("model"))
    } else {
        let plural = if rows.len() == 1 { "" } else { "es" };
        let fg = if rows.is_empty() { t.muted } else { t.cyan };
        (format!("{} match{plural}", rows.len()), fg)
    };
    let mut hits = Vec::new();
    let shell = render_picker_shell(
        frame,
        full,
        app,
        PickerShell {
            tab: PickerTab::Model,
            title,
            badge,
            border_color: t.magenta,
            placeholder: "Filter models or enter slug…",
            row_count: rows.len(),
        },
        &mut hits,
    );

    let list_area = shell.body;
    let sel_row = rows.get(app.overlay_selected);
    let sel_is_orch_preset = sel_row
        .is_some_and(|row| catalog.driver == "antigravity" && is_orchestrator_slug(&row.slug));
    let saved_default = app
        .settings
        .default_model_for(catalog.driver, app.acp_agent_id.as_deref());
    let effective_active = if app.picker_switches() {
        String::new()
    } else {
        app.effective_model_slug()
    };

    let sel_slug = sel_row.map(ModelPickerRow::slug);
    let sel_levels = catalog.effort_levels_for(sel_slug);
    let sel_def = catalog.default_effort_for(sel_slug);
    let eff_display = if sel_levels.is_empty() {
        "—".to_string()
    } else {
        app.picker_effort
            .as_deref()
            .filter(|e| sel_levels.iter().any(|l| l.eq_ignore_ascii_case(e)))
            .or(sel_def.as_deref())
            .or_else(|| sel_levels.first().map(String::as_str))
            .unwrap_or("default")
            .to_string()
    };

    let list_w = list_area.width as usize;
    let mut win_start = 0usize;
    let mut win_end = 0usize;
    if rows.is_empty() {
        let text = match app.harness_models.get(catalog.driver) {
            _ if app.harness_models_loading.contains(catalog.driver) => "Loading models…".into(),
            Some(Err(e)) if catalog.models.is_empty() => format!("No model list: {e}"),
            _ => "No matching models (Enter submits custom slug)".into(),
        };
        render_modal_empty(frame, list_area, &text, t);
    } else {
        let sel_idx = app.overlay_selected.min(rows.len().saturating_sub(1));
        let (start, end) = window_slice(rows.len(), sel_idx, list_area.height as usize);
        win_start = start;
        win_end = end;
        push_list_row_hits(&mut hits, list_area, start, end);

        for (offset, row) in rows[start..end].iter().enumerate() {
            let i = start + offset;
            let row_y = list_area.y.saturating_add(offset as u16);
            let row_rect = Rect {
                x: list_area.x,
                y: row_y,
                width: list_area.width,
                height: 1,
            };
            let is_sel = i == sel_idx;
            let slug = row.slug.as_str();
            let active =
                !effective_active.is_empty() && slug.eq_ignore_ascii_case(&effective_active);
            let chrome = modal_row_chrome(is_sel, active, t.magenta, t);
            let display = if row.name.trim().is_empty() {
                slug
            } else {
                row.name.as_str()
            };
            let mark = if active { "● " } else { "  " };
            let mark_style = if active {
                Style::default()
                    .fg(t.green)
                    .bg(chrome.bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                chrome.bg_style
            };
            let name_style = if is_sel {
                Style::default()
                    .fg(t.fg_bright)
                    .bg(chrome.bg)
                    .add_modifier(Modifier::BOLD)
            } else if active {
                Style::default().fg(t.fg_bright).bg(chrome.bg)
            } else {
                Style::default().fg(t.fg).bg(chrome.bg)
            };
            let base_w = 2 + mark.width() + display.width();
            let is_saved_default =
                saved_default.is_some_and(|d| d.model.eq_ignore_ascii_case(slug));
            let mut spans = vec![
                chrome.rail,
                Span::styled(mark, mark_style),
                Span::styled(display.to_string(), name_style),
            ];
            let mut cur_w = base_w;
            if is_sel {
                let row_levels = catalog.effort_levels_for(Some(slug));
                if !row_levels.is_empty() {
                    let row_def = catalog.default_effort_for(Some(slug));
                    let row_eff = app
                        .picker_effort
                        .as_deref()
                        .filter(|e| row_levels.iter().any(|l| l.eq_ignore_ascii_case(e)))
                        .or(row_def.as_deref())
                        .or_else(|| row_levels.first().map(String::as_str))
                        .unwrap_or("default");
                    let eff_badge = format!("◐ {row_eff}");
                    let badge_w = eff_badge.width();
                    if cur_w + 2 + badge_w <= list_w {
                        let badge_x = list_area.x.saturating_add((cur_w + 2) as u16);
                        push_clamped_hit(
                            &mut hits,
                            list_area,
                            Rect {
                                x: badge_x,
                                y: row_y,
                                width: badge_w as u16,
                                height: 1,
                            },
                            UiHit::OverlayCycleEffort,
                        );
                        spans.push(Span::styled("  ", chrome.bg_style));
                        spans.push(Span::styled(
                            eff_badge,
                            Style::default()
                                .fg(t.magenta)
                                .bg(chrome.bg)
                                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                        ));
                        cur_w += 2 + badge_w;
                    }
                }
            }
            if let Some(hint) = antigravity_orchestrator_preset_hint(catalog.driver, slug) {
                let star_reserve = if is_saved_default { 3 } else { 0 };
                if cur_w + 2 + hint.width() + star_reserve <= list_w {
                    spans.push(Span::styled("  ", chrome.bg_style));
                    spans.push(Span::styled(
                        hint,
                        Style::default().fg(t.muted).bg(chrome.bg),
                    ));
                    cur_w += 2 + hint.width();
                }
            }
            if is_saved_default {
                let def_tag = if !is_sel {
                    match saved_default.and_then(|d| d.effort.as_deref()) {
                        Some(eff) => {
                            let with_eff = format!("★ {eff}");
                            if cur_w + 2 + with_eff.width() <= list_w {
                                with_eff
                            } else {
                                "★".to_string()
                            }
                        }
                        None => "★".to_string(),
                    }
                } else {
                    "★".to_string()
                };
                if cur_w + 2 + def_tag.width() <= list_w {
                    spans.push(Span::styled("  ", chrome.bg_style));
                    spans.push(Span::styled(
                        def_tag,
                        Style::default()
                            .fg(t.yellow)
                            .bg(chrome.bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
            }
            let spans = highlight_modal_spans(spans, 2, &app.overlay_query, t);
            render_padded_row(frame, row_rect, spans, chrome.bg);
        }
    }

    if let Some(foot) = shell.footer {
        let speed = sel_row.and_then(|row| {
            speed_badge(
                catalog.speed_choices(row.slug()),
                app.picker_speed.as_deref(),
                true,
                t,
            )
        });
        let eff_val = format!("[{eff_display}]");
        let spd_w = speed.as_ref().map_or(0, |badge| 2 + badge.width());
        let (eff_lbl, apply_gap, apply_lbl, def_lbl) = [
            (" Effort: ", "  ", " Apply ", " ★ Default "),
            (" Eff: ", "  ", " Apply ", " ★ Default "),
            (" E:", " ", " Apply ", " ★ Def "),
            (" E:", " ", "Apply", "★Def"),
            (" ", " ", "Ok", "★Def"),
        ]
        .into_iter()
        .find(|(el, gap, apply, def)| {
            el.width() + eff_val.width() + spd_w + gap.width() + apply.width() + 1 + def.width()
                <= foot.width as usize
        })
        .unwrap_or((" ", " ", "Ok", "★Def"));
        let def_gap = " ";
        let mut cx = foot.x;
        let cy = foot.y;
        let eff_w = (eff_lbl.width() + eff_val.width()) as u16;
        let spd_w = spd_w as u16;
        let apply_w = apply_lbl.width() as u16;
        let def_w = def_lbl.width() as u16;
        if foot.height >= 1 {
            if !sel_levels.is_empty() {
                push_clamped_hit(
                    &mut hits,
                    foot,
                    Rect {
                        x: cx,
                        y: cy,
                        width: eff_w,
                        height: 1,
                    },
                    UiHit::OverlayCycleEffort,
                );
            }
            cx = cx.saturating_add(eff_w);
            push_clamped_hit(
                &mut hits,
                foot,
                Rect {
                    x: cx,
                    y: cy,
                    width: spd_w,
                    height: 1,
                },
                UiHit::OverlayCycleSpeed,
            );
            cx = cx.saturating_add(spd_w + apply_gap.width() as u16);
            push_clamped_hit(
                &mut hits,
                foot,
                Rect {
                    x: cx,
                    y: cy,
                    width: apply_w,
                    height: 1,
                },
                UiHit::OverlayApplyModel,
            );
            cx = cx.saturating_add(apply_w + def_gap.width() as u16);
            push_clamped_hit(
                &mut hits,
                foot,
                Rect {
                    x: cx,
                    y: cy,
                    width: def_w,
                    height: 1,
                },
                UiHit::OverlaySetDefaultModel,
            );
            let eff_val_style = if sel_levels.is_empty() {
                Style::default().fg(t.muted)
            } else {
                Style::default()
                    .fg(t.magenta)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(eff_lbl, Style::default().fg(t.muted)),
                    Span::styled(eff_val, eff_val_style),
                    Span::raw(if speed.is_some() { "  " } else { "" }),
                    speed.unwrap_or_default(),
                    Span::raw(apply_gap),
                    Span::styled(
                        apply_lbl,
                        Style::default()
                            .fg(t.contrast_fg(t.green))
                            .bg(t.green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(def_gap),
                    Span::styled(
                        def_lbl,
                        Style::default()
                            .fg(t.contrast_fg(t.cyan))
                            .bg(t.cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                ])),
                Rect {
                    x: foot.x,
                    y: foot.y,
                    width: foot.width,
                    height: 1,
                },
            );
        }
        if foot.height >= 2 {
            let wide = foot.width >= 46;
            let m_hint = if sel_is_orch_preset {
                if wide {
                    " Preset · Tab for Team · Alt+D default · Esc"
                } else {
                    " Preset · Tab Team · Alt+D def"
                }
            } else if wide {
                " Tab · ←/→ eff · Enter · Alt+D default · Esc"
            } else {
                " Tab · ←/→ eff · Alt+D def · Esc"
            };
            render_modal_footer_hint(
                frame,
                Rect {
                    x: foot.x,
                    y: foot.y.saturating_add(1),
                    width: foot.width,
                    height: 1,
                },
                m_hint,
                ModalScrollPos::from_window(app.overlay_selected, rows.len(), win_start, win_end),
                t,
            );
        }
    }
    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
