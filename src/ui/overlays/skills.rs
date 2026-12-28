//! The skills list and its confirmations.

use super::*;

#[derive(Debug, Clone)]
pub struct SkillActionStepView {
    pub op: String,
    pub from: String,
    pub to: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SkillView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub dir_path: String,
    pub source: String,
    pub origin: String,
    pub scope: String,
    pub harness_scope: Option<String>,
    pub harness_managed: bool,
    pub linked_harnesses: Vec<String>,
    pub duplicate_paths: Vec<String>,
    pub can_delete: bool,
    pub delete_label: String,
    pub delete_plan: Vec<SkillActionStepView>,
    pub can_dedup: bool,
    pub dedup_target: Option<String>,
    pub dedup_reason: Option<String>,
    pub dedup_plan: Vec<SkillActionStepView>,
    pub usage_count: u64,
    pub usage_sessions: u64,
    pub last_used: Option<String>,
    pub usage_by_harness: Vec<(String, u64)>,
    pub version: Option<String>,
    pub update_kind: String,
    pub remote_source: Option<String>,
    pub update_available: bool,
    pub latest_version: Option<String>,
    pub update_status: String,
    pub update_message: Option<String>,
    pub disabled: bool,
    pub disabled_scope: Option<String>,
}

pub(super) fn parse_action_plan(val: Option<&serde_json::Value>) -> Vec<SkillActionStepView> {
    val.and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let op = item.get("op")?.as_str()?.to_string();
                    let from = item.get("from")?.as_str()?.to_string();
                    let to = item.get("to").and_then(|v| v.as_str()).map(str::to_string);
                    let note = item
                        .get("note")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    Some(SkillActionStepView { op, from, to, note })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn active_harness_for_skills(app: &AppState) -> &str {
    app.overlay_data
        .get("activeHarness")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&app.osc_app)
}

pub(super) fn is_other_harness_internal_raw(
    harness_managed: bool,
    harness_scope: Option<&str>,
    active_harness: &str,
) -> bool {
    harness_managed
        && harness_scope.is_some_and(|hs| {
            !active_harness.is_empty() && !hs.eq_ignore_ascii_case(active_harness)
        })
}

pub(super) fn infer_harness_managed_from_origin(origin: &str) -> bool {
    matches!(
        origin,
        "claude-synced" | "claude-plugin" | "cursor-builtin" | "builtin"
    )
}

pub(super) fn infer_harness_scope_from_origin(origin: &str) -> Option<&'static str> {
    match origin {
        "claude-synced" | "claude-plugin" => Some("claude"),
        "cursor-builtin" => Some("cursor"),
        _ => None,
    }
}

pub fn hidden_other_harness_skill_count(app: &AppState) -> usize {
    let Some(arr) = app.overlay_data.get("skills").and_then(|v| v.as_array()) else {
        return 0;
    };
    let active = active_harness_for_skills(app);
    arr.iter()
        .filter(|s| {
            let origin = s.get("origin").and_then(|v| v.as_str()).unwrap_or("");
            let managed = s
                .get("harnessManaged")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| infer_harness_managed_from_origin(origin));
            let hscope = s
                .get("harnessScope")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .or_else(|| infer_harness_scope_from_origin(origin));
            is_other_harness_internal_raw(managed, hscope, active)
        })
        .count()
}

pub fn skill_scope_tab_of(scope: &str, harness_managed: bool) -> SkillScopeTab {
    if scope == "local" {
        SkillScopeTab::Project
    } else if scope == "builtin" || scope == "system" || harness_managed {
        SkillScopeTab::Native
    } else {
        SkillScopeTab::Global
    }
}

pub fn filtered_skill_views(app: &AppState) -> Vec<SkillView> {
    filtered_skill_views_with_tab(app, app.skills_scope_tab)
}

pub fn filtered_skill_views_with_tab(app: &AppState, scope_tab: SkillScopeTab) -> Vec<SkillView> {
    let show_internal = app.skills_show_other_harness_internal;
    skill_views(app, scope_tab, &app.overlay_query, show_internal)
}

/// What "dedup all" moves: the bridge does not know what the list is filtered by.
pub fn skills_to_dedup(app: &AppState) -> Vec<SkillView> {
    let mut skills = skill_views(app, SkillScopeTab::All, "", true);
    skills.retain(|skill| skill.can_dedup);
    skills
}

fn skill_views(
    app: &AppState,
    scope_tab: SkillScopeTab,
    query: &str,
    show_internal: bool,
) -> Vec<SkillView> {
    let q = query.trim().to_lowercase();
    let Some(arr) = app.overlay_data.get("skills").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let active_harness = active_harness_for_skills(app);
    let mut items: Vec<SkillView> = arr
        .iter()
        .filter_map(|s| {
            let name = s.get("name")?.as_str()?.to_string();
            let desc = s
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let source = s
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let origin = s
                .get("origin")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if source.is_empty() {
                        "user".into()
                    } else {
                        source.clone()
                    }
                });
            let scope = s
                .get("scope")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| match origin.as_str() {
                    "builtin" | "cursor-builtin" => "builtin".into(),
                    "omarchy" | "system" => "system".into(),
                    o if o.starts_with("project") || o == "local" => "local".into(),
                    _ => "global".into(),
                });
            let harness_scope = s
                .get("harnessScope")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .or_else(|| infer_harness_scope_from_origin(origin.as_str()))
                .map(str::to_string);
            let harness_managed = s
                .get("harnessManaged")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| infer_harness_managed_from_origin(origin.as_str()));
            if !show_internal
                && harness_managed
                && harness_scope.as_deref().is_some_and(|hs| {
                    !active_harness.is_empty() && !hs.eq_ignore_ascii_case(active_harness)
                })
            {
                return None;
            }
            if scope_tab != SkillScopeTab::All
                && skill_scope_tab_of(&scope, harness_managed) != scope_tab
            {
                return None;
            }
            let id = s
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("{scope}:{name}"));
            let dir_path = s
                .get("dirPath")
                .and_then(|v| v.as_str())
                .or_else(|| s.get("path").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            let linked_harnesses: Vec<String> = s
                .get("linkedHarnesses")
                .and_then(|v| v.as_array())
                .map(|xs| {
                    xs.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let duplicate_paths: Vec<String> = s
                .get("duplicatePaths")
                .and_then(|v| v.as_array())
                .map(|xs| {
                    xs.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let usage_count = s.get("usageCount").and_then(|v| v.as_u64()).unwrap_or(0);
            let usage_sessions = s.get("usageSessions").and_then(|v| v.as_u64()).unwrap_or(0);
            let last_used = s
                .get("lastUsed")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let mut usage_by_harness: Vec<(String, u64)> = s
                .get("usageByHarness")
                .and_then(|v| v.as_object())
                .map(|obj| {
                    obj.iter()
                        .filter_map(|(k, v)| v.as_u64().filter(|&n| n > 0).map(|n| (k.clone(), n)))
                        .collect()
                })
                .unwrap_or_default();
            usage_by_harness.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

            let version = s
                .get("version")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let update_kind = s
                .get("updateKind")
                .and_then(|v| v.as_str())
                .unwrap_or("none")
                .to_string();
            let remote_source = s
                .get("remoteSource")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let update_available = s
                .get("updateAvailable")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let latest_version = s
                .get("latestVersion")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let update_status = s
                .get("updateStatus")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            let update_message = s
                .get("updateMessage")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string);

            let can_delete = s
                .get("canDelete")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let delete_label = s
                .get("deleteLabel")
                .and_then(|v| v.as_str())
                .unwrap_or("Delete skill")
                .to_string();
            let delete_plan = parse_action_plan(s.get("deletePlan"));
            let can_dedup = s.get("canDedup").and_then(|v| v.as_bool()).unwrap_or(false);
            let dedup_target = s
                .get("dedupTarget")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let dedup_reason = s
                .get("dedupReason")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let dedup_plan = parse_action_plan(s.get("dedupPlan"));
            let disabled = s.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false);
            let disabled_scope = s
                .get("disabledScope")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string);

            if !q.is_empty() {
                let matches_unused = q == "unused" && usage_count == 0;
                let matches_dup = (q == "dup" || q == "dedup") && can_dedup;
                let matches_outdated = (q == "outdated" || q == "update") && update_available;
                let matches_disabled = (q == "disabled" || q == "off") && disabled;
                let matches_text = name.to_lowercase().contains(&q)
                    || desc.to_lowercase().contains(&q)
                    || origin.to_lowercase().contains(&q)
                    || scope.to_lowercase().contains(&q)
                    || linked_harnesses
                        .iter()
                        .any(|h| h.to_lowercase().contains(&q))
                    || remote_source
                        .as_deref()
                        .is_some_and(|r| r.to_lowercase().contains(&q));
                if !(matches_text
                    || matches_unused
                    || matches_dup
                    || matches_outdated
                    || matches_disabled)
                {
                    return None;
                }
            }

            Some(SkillView {
                id,
                name,
                description: desc,
                dir_path,
                source,
                origin,
                scope,
                harness_scope,
                harness_managed,
                linked_harnesses,
                duplicate_paths,
                can_delete,
                delete_label,
                delete_plan,
                can_dedup,
                dedup_target,
                dedup_reason,
                dedup_plan,
                usage_count,
                usage_sessions,
                last_used,
                usage_by_harness,
                version,
                update_kind,
                remote_source,
                update_available,
                latest_version,
                update_status,
                update_message,
                disabled,
                disabled_scope,
            })
        })
        .collect();

    let scope_rank = |sc: &str| -> u8 {
        match sc {
            "local" => 0,
            "global" => 1,
            "system" => 2,
            _ => 3,
        }
    };
    let cleanup_rank = |s: &SkillView| -> u8 {
        if !s.duplicate_paths.is_empty() {
            0
        } else if s.can_dedup {
            1
        } else if s.update_available {
            2
        } else if s.usage_count == 0 && s.can_delete && s.scope != "system" {
            3
        } else if s.usage_count == 0 {
            4
        } else {
            5
        }
    };

    match app.skills_sort {
        SkillSortMode::UsesDesc => items.sort_by(|a, b| {
            b.usage_count
                .cmp(&a.usage_count)
                .then_with(|| b.last_used.cmp(&a.last_used))
                .then_with(|| a.name.cmp(&b.name))
        }),
        SkillSortMode::RecentDesc => items.sort_by(|a, b| {
            b.last_used
                .is_some()
                .cmp(&a.last_used.is_some())
                .then_with(|| b.last_used.cmp(&a.last_used))
                .then_with(|| b.usage_count.cmp(&a.usage_count))
                .then_with(|| a.name.cmp(&b.name))
        }),
        SkillSortMode::NameAsc => items.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| scope_rank(&a.scope).cmp(&scope_rank(&b.scope)))
        }),
        SkillSortMode::Origin => items.sort_by(|a, b| {
            scope_rank(&a.scope)
                .cmp(&scope_rank(&b.scope))
                .then_with(|| a.origin.cmp(&b.origin))
                .then_with(|| b.usage_count.cmp(&a.usage_count))
                .then_with(|| a.name.cmp(&b.name))
        }),
        SkillSortMode::Cleanup => items.sort_by(|a, b| {
            cleanup_rank(a)
                .cmp(&cleanup_rank(b))
                .then_with(|| a.usage_count.cmp(&b.usage_count))
                .then_with(|| a.last_used.cmp(&b.last_used))
                .then_with(|| a.name.cmp(&b.name))
        }),
    }

    items
}

pub fn filtered_skills(app: &AppState) -> Vec<(String, String, String)> {
    filtered_skill_views(app)
        .into_iter()
        .map(|s| (s.name, s.description, s.source))
        .collect()
}

pub(super) fn tilde_shorten(path: &str, home_dir: &str) -> String {
    if !home_dir.is_empty() && path.starts_with(home_dir) {
        if path.len() == home_dir.len() {
            return "~".to_string();
        }
        if path.as_bytes().get(home_dir.len()) == Some(&b'/') {
            return format!("~{}", &path[home_dir.len()..]);
        }
    }
    path.to_string()
}

pub fn format_skill_last_used(iso_opt: Option<&str>, now_secs: i64) -> String {
    let Some(iso) = iso_opt.map(str::trim) else {
        return "Never".to_string();
    };
    let Some(ts) = parse_rfc3339_utc_secs(iso) else {
        return iso.get(0..10).unwrap_or("—").to_string();
    };
    let diff = now_secs.saturating_sub(ts);
    if diff < 60 {
        return "Just now".to_string();
    }
    if diff < 3600 {
        return format!("{}m ago", diff / 60);
    }
    if diff < 86_400 {
        return format!("{}h ago", diff / 3600);
    }
    if diff < 7 * 86_400 {
        return format!("{}d ago", diff / 86_400);
    }
    if let (Some(m_str), Some(d_str)) = (iso.get(5..7), iso.get(8..10)) {
        let month: usize = m_str.parse().unwrap_or(0);
        let day: u32 = d_str.parse().unwrap_or(0);
        let months = [
            "", "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        if (1..=12).contains(&month) && day > 0 {
            return format!("{} {:>2}", months[month], day);
        }
    }
    iso.get(0..10).unwrap_or("—").to_string()
}

pub(super) fn format_skill_origin_cell(sk: &SkillView) -> String {
    let base = match sk.origin.as_str() {
        "project:agents" => "proj/.agents",
        "project:claude" => "proj/.claude",
        "project:codex" => "proj/.codex",
        "project:cursor" => "proj/.cursor",
        "project:agent" => "proj/.agent",
        "project:gemini" => "proj/.gemini",
        "claude-plugin" => "claude-plug",
        "claude-synced" => "claude-sync",
        other => other,
    };
    if !sk.duplicate_paths.is_empty() {
        return format!("{base} (dup×{})", sk.duplicate_paths.len() + 1);
    }
    if sk.can_dedup {
        return format!("{base} →.agents");
    }
    let extras: Vec<&str> = sk
        .linked_harnesses
        .iter()
        .map(String::as_str)
        .filter(|&h| h != sk.origin)
        .collect();
    if extras.is_empty() {
        base.to_string()
    } else if extras.len() == 1 {
        format!("{base} (+{})", extras[0])
    } else {
        format!("{base} (×{})", sk.linked_harnesses.len())
    }
}

pub(super) fn format_skill_version_cell(sk: &SkillView) -> (String, u8) {
    // Returns (text, severity: 0=muted, 1=cyan, 2=green, 3=yellow)
    if sk.update_available {
        let v = sk.latest_version.as_deref().unwrap_or("new");
        return (format!("↑ {v}"), 3);
    }
    if sk.update_status == "up_to_date" {
        let v = sk.version.as_deref().unwrap_or("ok");
        return (format!("✓ {v}"), 2);
    }
    if sk.update_status == "modified" {
        return ("! mod".to_string(), 3);
    }
    if sk.update_kind == "system" {
        return ("system".to_string(), 0);
    }
    if let Some(ref v) = sk.version {
        return (v.clone(), if sk.update_kind != "none" { 1 } else { 0 });
    }
    if sk.remote_source.is_some() {
        return ("remote".to_string(), 1);
    }
    ("—".to_string(), 0)
}

pub(super) fn pad_or_trunc(text: &str, width: usize) -> String {
    let t = truncate_display(text, width);
    let pad = width.saturating_sub(t.width());
    format!("{t}{}", " ".repeat(pad))
}

pub(super) fn render_skills_confirm_dialog(
    frame: &mut Frame,
    modal: Rect,
    app: &AppState,
    skill: Option<&SkillView>,
    confirm: &crate::state::app::SkillConfirmState,
    home_dir: &str,
    hits: &mut Vec<HitRegion>,
) {
    let t = &app.theme;
    let is_delete = matches!(confirm.kind, SkillConfirmKind::Delete);
    let is_dedup_all = matches!(confirm.kind, SkillConfirmKind::DedupAll);
    let border_color = if is_delete { t.red } else { t.yellow };
    let title = if is_dedup_all {
        " Dedup All → .agents ".to_string()
    } else if is_delete {
        format!(
            " {} ",
            skill
                .map(|s| s.delete_label.as_str())
                .unwrap_or("Delete skill")
        )
    } else {
        " Dedup → .agents ".to_string()
    };

    let mut body: Vec<Line<'static>> = Vec::new();
    let mut target_toggle_line_idx: Option<usize> = None;

    if is_dedup_all {
        let candidates = skills_to_dedup(app);
        let eff_count = candidates.len();
        body.push(Line::from(vec![
            Span::styled(" Consolidate ", Style::default().fg(t.muted)),
            Span::styled(
                format!("{eff_count} skill{}", if eff_count == 1 { "" } else { "s" }),
                Style::default()
                    .fg(t.fg_bright)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                " into .agents/skills (symlinks preserved):",
                Style::default().fg(t.muted),
            ),
        ]));
        body.push(Line::from(""));
        for c in candidates.iter().take(6) {
            let reason = c.dedup_reason.as_deref().unwrap_or("move → .agents");
            body.push(Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    "MOVE   ",
                    Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{} ", c.name),
                    Style::default()
                        .fg(t.fg_bright)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("({reason})"), Style::default().fg(t.muted)),
            ]));
        }
        if candidates.len() > 6 {
            body.push(Line::from(Span::styled(
                format!(" … +{} more skill(s)", candidates.len() - 6),
                Style::default().fg(t.muted),
            )));
        }
        body.push(Line::from(Span::styled(
            " System, external, and harness-managed skills stay untouched.",
            Style::default().fg(t.muted),
        )));
    } else if let Some(skill) = skill {
        body.push(Line::from(vec![
            Span::styled(" Skill: ", Style::default().fg(t.muted)),
            Span::styled(
                skill.name.clone(),
                Style::default()
                    .fg(t.fg_bright)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  ({} · {})", skill.scope, skill.origin),
                Style::default().fg(t.muted),
            ),
        ]));
        body.push(Line::from(""));

        if let SkillConfirmKind::Dedup { target_global } = confirm.kind {
            let tgt_label = if target_global {
                skill
                    .dedup_target
                    .as_deref()
                    .filter(|p| p.contains("/.agents/skills/") && skill.scope != "local")
                    .map(|p| tilde_shorten(p, home_dir))
                    .unwrap_or_else(|| format!("~/.agents/skills/{}", skill.name))
            } else {
                format!("./.agents/skills/{}", skill.name)
            };
            if skill.scope == "local" {
                target_toggle_line_idx = Some(body.len());
                body.push(Line::from(vec![
                    Span::styled(" Target: ", Style::default().fg(t.muted)),
                    Span::styled(
                        tgt_label,
                        Style::default()
                            .fg(t.cyan)
                            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                    ),
                    Span::styled("  [t switch local/global]", Style::default().fg(t.muted)),
                ]));
                body.push(Line::from(""));
            } else {
                body.push(Line::from(vec![
                    Span::styled(" Target: ", Style::default().fg(t.muted)),
                    Span::styled(
                        tgt_label,
                        Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                    ),
                ]));
                body.push(Line::from(""));
            }
        }

        let plan = if is_delete {
            &skill.delete_plan
        } else {
            &skill.dedup_plan
        };
        let max_steps = 5usize;
        for step in plan.iter().take(max_steps) {
            let from_s = tilde_shorten(&step.from, home_dir);
            let (badge, badge_color, desc) = match step.op.as_str() {
                "remove_dir" => ("REMOVE ", t.red, from_s),
                "unlink" => ("UNLINK ", t.yellow, from_s),
                "move" => {
                    let to_s = step
                        .to
                        .as_deref()
                        .map(|p| tilde_shorten(p, home_dir))
                        .unwrap_or_default();
                    ("MOVE   ", t.cyan, format!("{from_s} → {to_s}"))
                }
                "symlink" => {
                    let to_s = step
                        .to
                        .as_deref()
                        .map(|p| tilde_shorten(p, home_dir))
                        .unwrap_or_default();
                    ("LINK   ", t.green, format!("{from_s} → {to_s}"))
                }
                "plugin_uninstall" => (
                    "PLUGIN ",
                    t.red,
                    step.note
                        .clone()
                        .unwrap_or_else(|| format!("claude plugin uninstall {from_s}")),
                ),
                _ => ("ACTION ", t.fg_soft, from_s),
            };
            body.push(Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    badge,
                    Style::default()
                        .fg(badge_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(desc, Style::default().fg(t.fg)),
            ]));
        }
        if plan.len() > max_steps {
            body.push(Line::from(Span::styled(
                format!(" … +{} more step(s)", plan.len() - max_steps),
                Style::default().fg(t.muted),
            )));
        }
        if is_delete && skill.scope == "system" {
            body.push(Line::from(Span::styled(
                " System files stay untouched (only symlinks unlinked).",
                Style::default().fg(t.muted),
            )));
        }
        if is_delete && skill.harness_managed {
            if let Some(ref hs) = skill.harness_scope {
                body.push(Line::from(Span::styled(
                    format!(" Warning: harness-managed skill for {hs}."),
                    Style::default().fg(t.yellow),
                )));
            }
        }
    }

    let max_line_w = body.iter().map(line_display_width).max().unwrap_or(36);
    let max_w = modal.width.saturating_sub(4).clamp(32, 78);
    let w = ((max_line_w + 4) as u16).clamp(36.min(max_w), max_w);
    let inner_w = w.saturating_sub(2) as usize;
    let body_rows = body.len();
    let h = ((body_rows + 4) as u16).min(modal.height.saturating_sub(2).max(7));
    let rect = centered_fixed_rect(modal, w, h);

    let confirm_shell = render_modal_shell(
        frame,
        rect,
        ModalShellSpec {
            title: &title,
            badge: None,
            border_color,
            header_rows: 0,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );
    let body_area = confirm_shell.body;

    for (idx, line) in body.into_iter().take(body_area.height as usize).enumerate() {
        let row_y = body_area.y.saturating_add(idx as u16);
        let trunc_spans: Vec<Span<'static>> = if line_display_width(&line) > inner_w {
            let plain: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            let style = line.spans.first().map(|s| s.style).unwrap_or_default();
            vec![Span::styled(truncate_display(&plain, inner_w), style)]
        } else {
            line.spans
        };
        frame.render_widget(
            Paragraph::new(Line::from(trunc_spans)),
            Rect {
                x: body_area.x,
                y: row_y,
                width: body_area.width,
                height: 1,
            },
        );
        if target_toggle_line_idx == Some(idx) {
            push_clamped_hit(
                hits,
                body_area,
                Rect {
                    x: body_area.x,
                    y: row_y,
                    width: body_area.width,
                    height: 1,
                },
                UiHit::OverlaySkillConfirmToggleTarget,
            );
        }
    }

    if let Some(foot) = confirm_shell.footer {
        let btn_y = foot.y;
        let ok_lbl = if is_delete {
            " [ OK · Delete ] "
        } else if is_dedup_all {
            " [ OK · Dedup All ] "
        } else {
            " [ OK · Dedup ] "
        };
        let cancel_lbl = " [ Cancel ] ";
        let ok_accent = if is_delete { t.red } else { t.green };
        let ok_style = if confirm.ok_focused {
            Style::default()
                .fg(t.contrast_fg(ok_accent))
                .bg(ok_accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(ok_accent)
                .add_modifier(Modifier::UNDERLINED)
        };
        let cancel_style = if !confirm.ok_focused {
            Style::default()
                .fg(t.contrast_fg(t.cyan))
                .bg(t.cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(t.muted)
                .add_modifier(Modifier::UNDERLINED)
        };

        let ok_x = foot.x.saturating_add(1);
        let ok_w = ok_lbl.width() as u16;
        let cancel_x = ok_x.saturating_add(ok_w).saturating_add(2);
        let cancel_w = cancel_lbl.width() as u16;
        push_clamped_hit(
            hits,
            foot,
            Rect {
                x: ok_x,
                y: btn_y,
                width: ok_w,
                height: 1,
            },
            UiHit::OverlaySkillConfirmOk,
        );
        push_clamped_hit(
            hits,
            foot,
            Rect {
                x: cancel_x,
                y: btn_y,
                width: cancel_w,
                height: 1,
            },
            UiHit::OverlaySkillConfirmCancel,
        );
        let mut btn_spans = vec![
            Span::raw(" "),
            Span::styled(ok_lbl, ok_style),
            Span::raw("  "),
            Span::styled(cancel_lbl, cancel_style),
        ];
        if inner_w >= (ok_w + cancel_w + 22) as usize {
            btn_spans.push(Span::styled(
                "   ←→/Tab · y/n",
                Style::default().fg(t.muted),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(btn_spans)),
            Rect {
                x: foot.x,
                y: btn_y,
                width: foot.width,
                height: 1,
            },
        );
    }
}

pub(super) fn render_skills(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let all_skills = filtered_skill_views_with_tab(app, SkillScopeTab::All);
    let mut tab_counts = [0usize; 4];
    tab_counts[0] = all_skills.len();
    for sk in &all_skills {
        match skill_scope_tab_of(&sk.scope, sk.harness_managed) {
            SkillScopeTab::Project => tab_counts[1] += 1,
            SkillScopeTab::Native => tab_counts[2] += 1,
            SkillScopeTab::Global => tab_counts[3] += 1,
            SkillScopeTab::All => {}
        }
    }
    let skills: Vec<SkillView> = if app.skills_scope_tab == SkillScopeTab::All {
        all_skills
    } else {
        all_skills
            .into_iter()
            .filter(|sk| skill_scope_tab_of(&sk.scope, sk.harness_managed) == app.skills_scope_tab)
            .collect()
    };
    let home_dir = app
        .overlay_data
        .get("homeDir")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let usage_meta = app.overlay_data.get("usageMeta");
    let usage_scanning = usage_meta
        .and_then(|m| m.get("scanning"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let cached_files = usage_meta
        .and_then(|m| m.get("cachedFiles"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let dedup_count = skills.iter().filter(|s| s.can_dedup).count();
    let outdated_count = skills.iter().filter(|s| s.update_available).count();
    let hidden_count = hidden_other_harness_skill_count(app);

    let max_w = (((full.width as u32) * 88 / 100) as u16).clamp(40, 114);
    let desired_w: usize = if tab_counts[0] == 0 && app.overlay_query.is_empty() {
        56
    } else if full.width >= 96 {
        104
    } else {
        (full.width as usize).saturating_sub(4)
    };
    let w = compact_modal_width(full, desired_w, 40, max_w);
    let inner_w = w.saturating_sub(2) as usize;

    let show_inspector = full.height >= 16 && !skills.is_empty();
    let inspector_rows: usize = if show_inspector { 5 } else { 0 }; // divider + 4 info rows
    let list_rows = skills.len().clamp(1, 14);
    // tabs(1) + header(1) + col_hdr(1) + list_rows + inspector + footer(1)
    let want_inner_h = 3 + list_rows + inspector_rows + 1;
    let max_h = (((full.height as u32) * 82 / 100) as u16).max(8);
    let h = compact_modal_height(full, want_inner_h, 7, max_h);
    let area = centered_fixed_rect(full, w, h);
    let badge_txt = if skills.is_empty() {
        "/skills".to_string()
    } else if skills.len() == 1 {
        "1 skill".to_string()
    } else {
        format!("{} skills", skills.len())
    };
    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "Skills",
            badge: Some((&badge_txt, t.muted)),
            border_color: t.magenta,
            header_rows: 0,
            footer_rows: 0,
            dividers: false,
        },
        t,
    );
    let inner = shell.inner;

    let mut constraints = vec![
        Constraint::Length(1), // Row 0: Scope tabs (all | project | native | global)
        Constraint::Length(1), // Row 1: Filter + summary + sort pill
        Constraint::Length(1), // Row 2: Column header
        Constraint::Min(1),    // Row 3: Scrollable list
    ];
    if show_inspector && inner.height >= 11 {
        constraints.push(Constraint::Length(5)); // Inspector pane
    }
    constraints.push(Constraint::Length(1)); // Footer action bar
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);
    let tabs_area = chunks[0];
    let top_area = chunks[1];
    let hdr_area = chunks[2];
    let list_area = chunks[3];
    let inspector_area = if show_inspector && chunks.len() == 6 {
        Some(chunks[4])
    } else {
        None
    };
    let foot_area = chunks[chunks.len() - 1];

    let mut hits = Vec::new();
    let sel_idx = app.overlay_selected.min(skills.len().saturating_sub(1));
    let selected_skill = skills.get(sel_idx);

    // 0) Scope Tabs Bar: all | project | native | global
    {
        let show_counts = inner_w >= 52 && !app.overlay_data.is_null();
        let compact_pad = inner_w < 46;
        let mut tab_spans: Vec<Span<'static>> = vec![Span::raw(" ")];
        let mut tx = tabs_area.x.saturating_add(1);
        let mut used_w = 1usize;
        for (idx, &tab) in SkillScopeTab::ALL_TABS.iter().enumerate() {
            if idx > 0 {
                let sep = if compact_pad { "│" } else { " │ " };
                tab_spans.push(Span::styled(sep, Style::default().fg(t.border)));
                let sw = sep.width();
                tx = tx.saturating_add(sw as u16);
                used_w += sw;
            }
            let count = tab_counts[idx];
            let lbl = if show_counts {
                format!(" {} {} ", tab.label(), count)
            } else {
                format!(" {} ", tab.label())
            };
            let is_active = app.skills_scope_tab == tab;
            let style = if is_active {
                Style::default()
                    .fg(t.contrast_fg(t.magenta))
                    .bg(t.magenta)
                    .add_modifier(Modifier::BOLD)
            } else if count == 0 && !app.overlay_data.is_null() {
                Style::default().fg(t.muted)
            } else {
                Style::default().fg(t.fg_soft)
            };
            let lw = lbl.width();
            if app.skills_confirm.is_none() {
                push_clamped_hit(
                    &mut hits,
                    tabs_area,
                    Rect {
                        x: tx,
                        y: tabs_area.y,
                        width: lw as u16,
                        height: 1,
                    },
                    UiHit::OverlaySkillScopeTab(tab),
                );
            }
            tab_spans.push(Span::styled(lbl, style));
            tx = tx.saturating_add(lw as u16);
            used_w += lw;
        }
        let hint = "←→ scope ";
        let hint_w = hint.width();
        if inner_w >= used_w + hint_w + 2 {
            tab_spans.push(Span::raw(" ".repeat(inner_w - used_w - hint_w)));
            tab_spans.push(Span::styled(hint, Style::default().fg(t.muted)));
        }
        frame.render_widget(Paragraph::new(Line::from(tab_spans)), tabs_area);
    }

    // 1) Top bar: Filter chip + right-aligned summary, hidden-internal toggle & Sort pill
    {
        let sort_pill = format!("[s {}]", app.skills_sort.label());
        let hidden_pill: Option<String> = if hidden_count > 0 {
            if app.skills_show_other_harness_internal {
                Some("[h hide ext]".to_string())
            } else {
                Some(format!("[h +{hidden_count} hidden]"))
            }
        } else {
            None
        };
        let mut right_parts: Vec<Span<'static>> = Vec::new();
        if let Some(ref busy) = app.skills_busy {
            right_parts.push(Span::styled(
                format!("{} {}  ", app.spinner_glyph(), truncate_display(busy, 24)),
                Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
            ));
        } else if usage_scanning {
            right_parts.push(Span::styled(
                format!("{} scanning logs…  ", app.spinner_glyph()),
                Style::default().fg(t.cyan),
            ));
        } else if inner_w >= 72 {
            let mut summary = format!("{} skills", skills.len());
            if dedup_count > 0 {
                summary.push_str(&format!(" · {dedup_count} →.agents"));
            }
            if outdated_count > 0 {
                summary.push_str(&format!(" · {outdated_count} ↑"));
            }
            if cached_files > 0 && inner_w >= 98 {
                summary.push_str(&format!(" · {cached_files} logs cached"));
            }
            right_parts.push(Span::styled(
                format!("{summary}  "),
                Style::default().fg(t.muted),
            ));
        }
        let sort_w = sort_pill.width();
        let hidden_w = hidden_pill.as_ref().map(|p| p.width() + 1).unwrap_or(0);
        let right_w: usize = right_parts
            .iter()
            .map(|s| s.content.as_ref().width())
            .sum::<usize>()
            + hidden_w
            + sort_w
            + 1;

        let filter_avail = inner_w.saturating_sub(right_w + 2).max(10);
        let (filter_spans, filter_w) = if app.skills_filter_mode {
            let qdisp = end_that_fits(&app.overlay_query, filter_avail.saturating_sub(4));
            let text = format!(" / {qdisp}_");
            let tw = text.width();
            (
                vec![Span::styled(
                    text,
                    Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                )],
                tw,
            )
        } else if !app.overlay_query.is_empty() {
            let qdisp = truncate_display(&app.overlay_query, filter_avail.saturating_sub(4));
            let text = format!(" / {qdisp}");
            let tw = text.width();
            (
                vec![Span::styled(
                    text,
                    Style::default()
                        .fg(t.fg_bright)
                        .add_modifier(Modifier::UNDERLINED),
                )],
                tw,
            )
        } else {
            let text = " [/ filter]";
            (
                vec![Span::styled(text, Style::default().fg(t.muted))],
                text.width(),
            )
        };

        let gap = inner_w.saturating_sub(filter_w + right_w);
        let mut top_spans = filter_spans;
        top_spans.push(Span::raw(" ".repeat(gap)));
        top_spans.extend(right_parts);
        let mut cur_rx = top_area.x.saturating_add(
            (filter_w + gap + right_w.saturating_sub(hidden_w + sort_w + 1)) as u16,
        );
        if let Some(ref hp) = hidden_pill {
            let hpw = hp.width() as u16;
            let hp_style = if app.skills_show_other_harness_internal {
                Style::default()
                    .fg(t.yellow)
                    .add_modifier(Modifier::UNDERLINED)
            } else {
                Style::default()
                    .fg(t.muted)
                    .add_modifier(Modifier::UNDERLINED)
            };
            top_spans.push(Span::styled(hp.clone(), hp_style));
            top_spans.push(Span::raw(" "));
            if app.skills_confirm.is_none() {
                push_clamped_hit(
                    &mut hits,
                    top_area,
                    Rect {
                        x: cur_rx,
                        y: top_area.y,
                        width: hpw,
                        height: 1,
                    },
                    UiHit::OverlaySkillToggleHidden,
                );
            }
            cur_rx = cur_rx.saturating_add(hpw).saturating_add(1);
        }
        let sort_x = cur_rx;
        top_spans.push(Span::styled(
            sort_pill,
            Style::default()
                .fg(t.cyan)
                .add_modifier(Modifier::UNDERLINED),
        ));
        top_spans.push(Span::raw(" "));

        if app.skills_confirm.is_none() {
            push_clamped_hit(
                &mut hits,
                top_area,
                Rect {
                    x: top_area.x,
                    y: top_area.y,
                    width: filter_w as u16,
                    height: 1,
                },
                UiHit::OverlaySkillFilter,
            );
            push_clamped_hit(
                &mut hits,
                top_area,
                Rect {
                    x: sort_x,
                    y: top_area.y,
                    width: sort_w as u16,
                    height: 1,
                },
                UiHit::OverlaySkillSort,
            );
        }
        frame.render_widget(Paragraph::new(Line::from(top_spans)), top_area);
    }

    // 2) Responsive column widths
    let show_ver = inner_w >= 86;
    let show_last = inner_w >= 66;
    let show_scope = inner_w >= 56;
    let ver_w: usize = if show_ver { 10 } else { 0 };
    let last_w: usize = if show_last { 8 } else { 0 };
    let uses_w: usize = 5;
    let scope_w: usize = if show_scope { 7 } else { 0 };
    let fixed_w = 2 // leading "▸ "
        + 1 + uses_w
        + if show_scope { 1 + scope_w } else { 0 }
        + if show_last { 2 + last_w } else { 0 }
        + if show_ver { 2 + ver_w } else { 0 }
        + 3; // gaps + trailing space
    let flex_w = inner_w.saturating_sub(fixed_w).max(16);
    let name_w = (flex_w * 52 / 100).clamp(12, 26);
    let origin_w = flex_w.saturating_sub(name_w).max(8);

    // Column Header row
    {
        let mut h_str = format!(
            "  {} {}",
            pad_or_trunc("Skill", name_w),
            pad_or_trunc("Origin", origin_w)
        );
        if show_scope {
            h_str.push_str(&format!(" {}", pad_or_trunc("Scope", scope_w)));
        }
        h_str.push_str(&format!(" {:>uses_w$}", "Uses"));
        if show_last {
            h_str.push_str(&format!("  {}", pad_or_trunc("Last", last_w)));
        }
        if show_ver {
            h_str.push_str(&format!("  {}", pad_or_trunc("Version", ver_w)));
        }
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_display(&h_str, inner_w),
                Style::default().fg(t.muted).add_modifier(Modifier::BOLD),
            ))),
            hdr_area,
        );
    }

    // 3) Scrollable Skill Rows
    if app.overlay_data.is_null() {
        render_modal_empty(frame, list_area, "Loading skills…", t);
    } else if skills.is_empty() {
        let empty_msg = if !app.overlay_query.is_empty() {
            "No matching skills."
        } else {
            match app.skills_scope_tab {
                SkillScopeTab::All => "No matching skills.",
                SkillScopeTab::Project => "No project skills in this workspace.",
                SkillScopeTab::Native => "No native skills.",
                SkillScopeTab::Global => "No global skills.",
            }
        };
        render_modal_empty(frame, list_area, empty_msg, t);
    } else {
        let (start, end) = window_slice(skills.len(), sel_idx, list_area.height as usize);
        if app.skills_confirm.is_none() {
            push_list_row_hits(&mut hits, list_area, start, end);
        }
        for (offset, sk) in skills[start..end].iter().enumerate() {
            let i = start + offset;
            let row_y = list_area.y.saturating_add(offset as u16);
            let is_sel = i == sel_idx;
            let chrome = modal_row_chrome(is_sel, false, t.magenta, t);

            let display_name = if sk.disabled {
                format!("○ {}", sk.name)
            } else {
                sk.name.clone()
            };
            let name_cell = pad_or_trunc(&display_name, name_w);
            let origin_txt = format_skill_origin_cell(sk);
            let origin_cell = pad_or_trunc(&origin_txt, origin_w);
            let uses_cell = format!("{:>uses_w$}", sk.usage_count);
            let last_txt = format_skill_last_used(sk.last_used.as_deref(), now_secs);
            let last_cell = pad_or_trunc(&last_txt, last_w);
            let (ver_txt, ver_sev) = format_skill_version_cell(sk);
            let ver_cell = pad_or_trunc(&ver_txt, ver_w);

            let name_style = if sk.disabled {
                let mut s = Style::default().fg(t.muted).bg(chrome.bg);
                if is_sel {
                    s = s.add_modifier(Modifier::BOLD);
                }
                s
            } else if is_sel {
                Style::default()
                    .fg(t.fg_bright)
                    .bg(chrome.bg)
                    .add_modifier(Modifier::BOLD)
            } else if sk.usage_count == 0 && sk.scope != "system" {
                Style::default().fg(t.fg_soft).bg(chrome.bg)
            } else {
                Style::default().fg(t.fg_bright).bg(chrome.bg)
            };
            let origin_color = if !sk.duplicate_paths.is_empty() || sk.can_dedup {
                t.yellow
            } else if sk.scope == "local" {
                t.green
            } else if sk.scope == "system" || sk.scope == "builtin" {
                t.muted
            } else {
                t.cyan
            };
            let scope_color = match sk.scope.as_str() {
                "local" => t.green,
                "global" => t.fg_soft,
                _ => t.muted,
            };
            let uses_color = if sk.usage_count == 0 { t.muted } else { t.fg };
            let last_color = if sk.last_used.is_none() {
                t.muted
            } else {
                t.fg_soft
            };
            let ver_color = match ver_sev {
                3 => t.yellow,
                2 => t.green,
                1 => t.cyan,
                _ => t.muted,
            };

            let mut spans = vec![
                chrome.rail,
                Span::styled(name_cell, name_style),
                Span::styled(" ", chrome.bg_style),
                Span::styled(origin_cell, Style::default().fg(origin_color).bg(chrome.bg)),
            ];
            if show_scope {
                spans.push(Span::styled(" ", chrome.bg_style));
                spans.push(Span::styled(
                    pad_or_trunc(&sk.scope, scope_w),
                    Style::default().fg(scope_color).bg(chrome.bg),
                ));
            }
            spans.push(Span::styled(" ", chrome.bg_style));
            spans.push(Span::styled(
                uses_cell,
                Style::default().fg(uses_color).bg(chrome.bg),
            ));
            if show_last {
                spans.push(Span::styled("  ", chrome.bg_style));
                spans.push(Span::styled(
                    last_cell,
                    Style::default().fg(last_color).bg(chrome.bg),
                ));
            }
            if show_ver {
                spans.push(Span::styled("  ", chrome.bg_style));
                let vs = if ver_sev == 3 {
                    Style::default()
                        .fg(ver_color)
                        .bg(chrome.bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(ver_color).bg(chrome.bg)
                };
                spans.push(Span::styled(ver_cell, vs));
            }
            let spans = highlight_modal_spans(spans, 1, &app.overlay_query, t);
            render_padded_row(
                frame,
                Rect {
                    x: list_area.x,
                    y: row_y,
                    width: list_area.width,
                    height: 1,
                },
                spans,
                chrome.bg,
            );
        }
    }

    // 4) Selected Skill Inspector Pane
    if let (Some(insp), Some(sk)) = (inspector_area, selected_skill) {
        let div = format!(" {}", "─".repeat(inner_w.saturating_sub(2)));
        let mut insp_lines: Vec<Line<'static>> =
            vec![Line::from(Span::styled(div, Style::default().fg(t.border)))];

        // Line 1: Selected + linked harnesses + usage breakdown
        let mut l1 = vec![
            Span::styled(" ", Style::default()),
            Span::styled(
                sk.name.clone(),
                Style::default()
                    .fg(t.fg_bright)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" · {} · {}", sk.scope, sk.origin),
                Style::default().fg(t.cyan),
            ),
        ];
        if sk.disabled {
            let sc = sk.disabled_scope.as_deref().unwrap_or("global");
            l1.push(Span::styled(
                format!("  ○ disabled ({sc})"),
                Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
            ));
        }
        if !sk.linked_harnesses.is_empty() {
            l1.push(Span::styled(
                format!("  [{}]", sk.linked_harnesses.join(", ")),
                Style::default().fg(t.muted),
            ));
        }
        if sk.usage_count > 0 {
            let breakdown = sk
                .usage_by_harness
                .iter()
                .take(3)
                .map(|(h, c)| format!("{h}:{c}"))
                .collect::<Vec<_>>()
                .join(" ");
            let extra = if breakdown.is_empty() {
                format!("  · {} uses ({} sess)", sk.usage_count, sk.usage_sessions)
            } else {
                format!(
                    "  · {} uses / {} sess ({})",
                    sk.usage_count, sk.usage_sessions, breakdown
                )
            };
            l1.push(Span::styled(extra, Style::default().fg(t.fg_soft)));
        } else {
            l1.push(Span::styled(
                "  · never used in local logs",
                Style::default().fg(t.muted),
            ));
        }
        insp_lines.push(Line::from(l1));

        // Line 2: Path + Dedup status
        let path_disp = if sk.dir_path.is_empty() {
            "—".to_string()
        } else {
            tilde_shorten(&sk.dir_path, home_dir)
        };
        let (tail, tail_style) = match (&sk.dedup_reason, &sk.harness_scope) {
            (Some(reason), _) => (
                format!("  ⚡ {reason} ([m])"),
                Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
            ),
            (None, Some(hs)) if sk.harness_managed => (
                format!("  ({hs}-only harness skill)"),
                Style::default().fg(t.muted),
            ),
            _ => Default::default(),
        };
        let path_w = inner_w.saturating_sub(9 + tail.width()).max(18);
        insp_lines.push(Line::from(vec![
            Span::styled(" Path:   ", Style::default().fg(t.muted)),
            Span::styled(
                truncate_display(&path_disp, path_w),
                Style::default().fg(t.fg),
            ),
            Span::styled(tail, tail_style),
        ]));

        // Line 3: Remote / Version / Update status
        let upd_text = match sk.update_kind.as_str() {
            "system" => "OS-managed (update via Omarchy)".to_string(),
            "none" => {
                if let Some(ref v) = sk.version {
                    format!("{v} · local folder (no tracked remote)")
                } else {
                    "local folder (no tracked remote — install via npx skills to track)".to_string()
                }
            }
            kind => {
                let src = sk.remote_source.as_deref().unwrap_or(kind);
                let ver = sk.version.as_deref().unwrap_or("");
                let msg = sk.update_message.as_deref().unwrap_or("");
                let mut s = format!("{src} ({kind})");
                if !ver.is_empty() {
                    s.push_str(&format!(" · {ver}"));
                }
                if !msg.is_empty() {
                    s.push_str(&format!(" · {msg}"));
                }
                s
            }
        };
        let upd_color = if sk.update_available {
            t.yellow
        } else if sk.update_status == "up_to_date" {
            t.green
        } else if sk.update_kind != "none" && sk.update_kind != "system" {
            t.cyan
        } else {
            t.muted
        };
        insp_lines.push(Line::from(vec![
            Span::styled(" Update: ", Style::default().fg(t.muted)),
            Span::styled(
                truncate_display(&upd_text, inner_w.saturating_sub(10)),
                Style::default().fg(upd_color),
            ),
        ]));

        // Line 4: Description
        let desc_clean = if sk.description.is_empty() {
            "—".to_string()
        } else {
            one_line(&sk.description)
        };
        insp_lines.push(Line::from(vec![
            Span::styled(" Desc:   ", Style::default().fg(t.muted)),
            Span::styled(
                truncate_display(&desc_clean, inner_w.saturating_sub(10)),
                Style::default().fg(t.fg_soft),
            ),
        ]));

        frame.render_widget(Paragraph::new(insp_lines), insp);
    }

    // 5) Footer Action Bar (clickable buttons!)
    if app.skills_filter_mode {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    " FILTER MODE ",
                    Style::default()
                        .fg(t.contrast_fg(t.cyan))
                        .bg(t.cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " Type to filter (try: codex, local, unused, dup) · Enter/Esc done",
                    Style::default().fg(t.muted),
                ),
            ])),
            foot_area,
        );
    } else {
        let can_dedup = selected_skill.is_some_and(|s| s.can_dedup);
        let can_del = selected_skill.is_some_and(|s| s.can_delete);
        let can_upd =
            selected_skill.is_some_and(|s| s.update_kind != "none" && s.update_kind != "system");
        let has_upd = selected_skill.is_some_and(|s| s.update_available);

        let mut f_spans: Vec<Span<'static>> = vec![Span::raw(" ")];
        let mut fx = foot_area.x.saturating_add(1);
        let end_x = foot_area.x.saturating_add(foot_area.width);
        let mut push_btn = |label: &'static str, style: Style, hit: Option<UiHit>| {
            let bw = label.width() as u16;
            if fx.saturating_add(bw) > end_x {
                return;
            }
            if let Some(h) = hit {
                if app.skills_confirm.is_none() {
                    push_clamped_hit(
                        &mut hits,
                        foot_area,
                        Rect {
                            x: fx,
                            y: foot_area.y,
                            width: bw,
                            height: 1,
                        },
                        h,
                    );
                }
            }
            f_spans.push(Span::styled(label, style));
            f_spans.push(Span::raw(" "));
            fx = fx.saturating_add(bw).saturating_add(1);
        };

        push_btn("[Enter insert]", Style::default().fg(t.fg_soft), None);
        let toggle_lbl = if selected_skill.is_some_and(|s| s.disabled) {
            "[e enable]"
        } else {
            "[e disable]"
        };
        push_btn(
            toggle_lbl,
            if selected_skill.is_some() {
                Style::default()
                    .fg(t.cyan)
                    .add_modifier(Modifier::UNDERLINED)
            } else {
                Style::default().fg(t.muted)
            },
            Some(UiHit::OverlaySkillToggleEnabled),
        );
        push_btn(
            "[/ filter]",
            Style::default()
                .fg(t.cyan)
                .add_modifier(Modifier::UNDERLINED),
            Some(UiHit::OverlaySkillFilter),
        );
        push_btn(
            "[s sort]",
            Style::default()
                .fg(t.cyan)
                .add_modifier(Modifier::UNDERLINED),
            Some(UiHit::OverlaySkillSort),
        );
        push_btn(
            "[m dedup]",
            if can_dedup {
                Style::default()
                    .fg(t.yellow)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default().fg(t.muted)
            },
            Some(UiHit::OverlaySkillDedup),
        );
        if dedup_count > 0 {
            push_btn(
                "[M dedup all]",
                Style::default()
                    .fg(t.yellow)
                    .add_modifier(Modifier::UNDERLINED),
                Some(UiHit::OverlaySkillDedupAll),
            );
        }
        push_btn(
            "[d delete]",
            if can_del {
                Style::default()
                    .fg(t.red)
                    .add_modifier(Modifier::UNDERLINED)
            } else {
                Style::default().fg(t.muted)
            },
            Some(UiHit::OverlaySkillDelete),
        );
        push_btn(
            if has_upd {
                "[u update↑]"
            } else {
                "[u update]"
            },
            if has_upd {
                Style::default()
                    .fg(t.yellow)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else if can_upd {
                Style::default()
                    .fg(t.green)
                    .add_modifier(Modifier::UNDERLINED)
            } else {
                Style::default().fg(t.muted)
            },
            Some(UiHit::OverlaySkillUpdate),
        );
        push_btn(
            "[c check]",
            Style::default()
                .fg(t.cyan)
                .add_modifier(Modifier::UNDERLINED),
            Some(UiHit::OverlaySkillCheckUpdates),
        );
        if fx.saturating_add(6) <= end_x {
            f_spans.push(Span::styled("· Esc", Style::default().fg(t.muted)));
        }
        frame.render_widget(Paragraph::new(Line::from(f_spans)), foot_area);
    }

    // 6) Inline Confirmation Dialog (if Delete, Dedup, or Dedup All pending)
    if let Some(ref confirm) = app.skills_confirm {
        let target_skill = skills
            .iter()
            .find(|s| s.id == confirm.skill_id)
            .or(selected_skill);
        if target_skill.is_some() || matches!(confirm.kind, SkillConfirmKind::DedupAll) {
            render_skills_confirm_dialog(
                frame,
                area,
                app,
                target_skill,
                confirm,
                home_dir,
                &mut hits,
            );
        }
    }

    OverlayLayout {
        modal: area,
        hits,
        media: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_skill_last_used_handles_multibyte_leading_whitespace_without_panicking() {
        let formatted = format_skill_last_used(Some("\u{3000}2020-03-09T00:00:00Z"), 1_800_000_000);
        assert_eq!(formatted, "Mar  9");
    }
}
