//! Slash commands and the help entries that run them.

use super::*;

#[derive(Debug, Clone, Copy)]
pub(super) struct BuiltinSlashSpec {
    pub(super) name: &'static str,
    pub(super) aliases: &'static [&'static str],
    pub(super) description: &'static str,
    pub(super) tier: u8, // 1 = TUI builtin, 2 = cross-harness trait
    pub(super) immediate: bool,
}

/// Single source of truth for all TUI-handled slash commands.
/// Autocomplete (`build_slash_popup_items`), `is_local_slash`, and `is_immediate_local_slash`
/// all derive directly from this table so adding a command here automatically wires them up.
/// It also hides the harness's command of the same name or alias (`without_ours`), which would
/// change the model, the mode or the conversation behind our back.
pub(super) const BUILTIN_SLASH_SPECS: &[BuiltinSlashSpec] = &[
    BuiltinSlashSpec {
        name: "harness",
        aliases: &[],
        description: "Switch harness (with optional context handoff)",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "model",
        aliases: &[],
        description: "Open fuzzy model & effort picker",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "status",
        aliases: &[],
        description: "Show session, harness, auth & daemon status",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "login",
        aliases: &[],
        description: "Sign in to the active harness (e.g. Cursor)",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "logout",
        aliases: &[],
        description: "Sign out of the active harness",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "context",
        aliases: &["autocompact"],
        description: "Inspect context window usage & breakdown",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "mcp",
        aliases: &[],
        description: "Toggle session MCP servers",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "skills",
        aliases: &["skill-doctor"],
        description: "Browse & invoke merged skills",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "rules",
        aliases: &[],
        description: "Standing instructions for agents: read, turn on and off",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "settings",
        aliases: &["config"],
        description: "Configure TUI settings",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "plugins",
        aliases: &[],
        description: "Turn plugins on and off",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "attach",
        aliases: &[],
        description: "Attach local image or document",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "rename",
        aliases: &[],
        description: "Rename current session (empty prefills editor)",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "copy",
        aliases: &[],
        description: "Copy last reply (or /copy code | all) to clipboard",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "export",
        aliases: &[],
        description: "Export conversation transcript to Markdown",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "rewind",
        aliases: &[],
        description: "Roll back last N turns (alias /undo)",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "undo",
        aliases: &[],
        description: "Roll back last N turns (alias for /rewind)",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "rollback",
        aliases: &[],
        description: "Roll back last N turns and workspace files (2-step confirm)",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "continue",
        aliases: &["retry"],
        description: "Continue interrupted or failed turn in-place",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "new",
        aliases: &[],
        description: "Start a new conversation session",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "clear",
        aliases: &[],
        description: "Start a fresh conversation (alias for /new)",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "fork",
        aliases: &[],
        description: "Fork current conversation",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "resume",
        aliases: &[],
        description: "Resume a saved session",
        tier: 1,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "diff",
        aliases: &[],
        description: "Open changed-files diff viewer",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "doc",
        aliases: &[],
        description: "Open file or Markdown doc drawer",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "bg",
        aliases: &[],
        description: "Open, close, or kill background task terminal",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "reload",
        aliases: &[],
        description: "Hot-reload TUI binary and/or bridge daemon",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "help",
        aliases: &[],
        description: "Show keybindings & slash reference",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "exit",
        aliases: &["quit"],
        description: "Exit eixo cleanly",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "fast",
        aliases: &[],
        description: "Toggle fast/ultrafast speed tier",
        tier: 2,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "effort",
        aliases: &[],
        description: "Set reasoning effort level",
        tier: 2,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "plan",
        aliases: &[],
        description: "Plan mode on, or back to the mode before",
        tier: 2,
        immediate: false,
    },
    BuiltinSlashSpec {
        name: "mode",
        aliases: &[],
        description: "What the agent may do without asking",
        tier: 2,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "bypass",
        aliases: &[],
        description: "Bypass permissions in all sessions, until eixo closes",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "team",
        aliases: &[],
        description: "Lead executors on any harness: on, off, steer, ask, stop, close",
        tier: 1,
        immediate: true,
    },
    BuiltinSlashSpec {
        name: "compact",
        aliases: &[],
        description: "Compact thread context",
        tier: 2,
        immediate: false,
    },
];

pub(super) fn lookup_builtin_slash(cmd: &str) -> Option<&'static BuiltinSlashSpec> {
    BUILTIN_SLASH_SPECS
        .iter()
        .find(|spec| spec.name == cmd || spec.aliases.contains(&cmd))
}

pub(super) fn score_slash_match(name: &str, query: &str) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    if name == query {
        return Some(0);
    }
    if name.starts_with(query) {
        return Some(10);
    }
    if let Some(pos) = name.find(query) {
        let prev_is_boundary = name[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| matches!(c, '-' | '_' | ':' | '/'));
        return Some(if prev_is_boundary { 20 } else { 30 });
    }
    // Fuzzy subsequence fallback
    let mut qi = query.chars().peekable();
    let mut gaps = 0u32;
    let mut started = false;
    for c in name.chars() {
        if qi.peek() == Some(&c) {
            qi.next();
            started = true;
            if qi.peek().is_none() {
                return Some(60 + gaps.min(39));
            }
        } else if started {
            gaps = gaps.saturating_add(1);
        }
    }
    None
}

pub(super) fn build_slash_popup_items(
    query: &str,
    plugins: &PluginBoard,
    remote_items: &[PopupItem],
) -> Vec<PopupItem> {
    let mut merged: Vec<(u8, String, PopupItem)> =
        Vec::with_capacity(BUILTIN_SLASH_SPECS.len() + remote_items.len());
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    for spec in BUILTIN_SLASH_SPECS {
        seen.insert(spec.name.to_string());
        for &alias in spec.aliases {
            seen.insert(alias.to_string());
        }
        merged.push((
            spec.tier,
            spec.name.to_string(),
            PopupItem {
                label: format!("/{}", spec.name),
                value: format!("/{}", spec.name),
                description: Some(spec.description.into()),
                badge: Some(if spec.tier == 1 {
                    "tui".into()
                } else {
                    "trait".into()
                }),
            },
        ));
    }

    for command in &plugins.commands {
        let name = command.name.trim_start_matches('/').to_string();
        seen.insert(name.clone());
        let described = Some(command.description.clone()).filter(|d| !d.is_empty());
        let item = PopupItem {
            label: command.name.clone(),
            value: command.name.clone(),
            description: described.map(|d| sanitize_terminal_text(&d)),
            badge: Some("plugin".into()),
        };
        merged.push((1, name, item));
    }

    for item in remote_items {
        // Skip legacy builtin duplicates from older bridge daemons; TUI owns its own builtins.
        if matches!(item.badge.as_deref(), Some("tui") | Some("trait")) {
            continue;
        }
        let clean = item.value.trim_start_matches('/').trim();
        if clean.is_empty() {
            continue;
        }
        let key = clean.to_ascii_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        merged.push((
            3,
            key,
            PopupItem {
                label: format!("/{clean}"),
                value: format!("/{clean}"),
                description: item.description.clone(),
                badge: item.badge.clone(),
            },
        ));
    }

    let q = query.trim().trim_start_matches('/').to_ascii_lowercase();
    if q.is_empty() {
        return merged.into_iter().map(|(_, _, item)| item).collect();
    }

    let mut scored: Vec<(u32, String, PopupItem)> = merged
        .into_iter()
        .filter_map(|(tier, name, item)| {
            score_slash_match(&name, &q).map(|s| (s + u32::from(tier), name, item))
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, item)| item).collect()
}

pub(super) fn cached_remote_slash_items(app: &AppState) -> Vec<PopupItem> {
    app.slash_commands
        .iter()
        .map(|sc| {
            let name = sc.name.trim_start_matches('/');
            PopupItem {
                label: format!("/{name}"),
                value: format!("/{name}"),
                description: sc.description.clone(),
                badge: sc.badge.clone().or_else(|| Some(app.osc_app.clone())),
            }
        })
        .collect()
}

const HARNESS_HINT_MAX_COLS: usize = 36;
/// Ranks a command found by its description after those with the text in their name, and before
/// those that only have its letters somewhere.
const DESCRIPTION_MATCH_SCORE: u32 = 50;
const DESCRIPTION_MATCH_MIN_CHARS: usize = 3;

/// The commands of a harness that we have no command of our own for.
pub(super) fn without_ours(mut commands: Vec<SlashCommandInfo>) -> Vec<SlashCommandInfo> {
    commands.retain(|command| {
        let name = command.name.trim_start_matches('/').to_ascii_lowercase();
        lookup_builtin_slash(&name).is_none()
    });
    commands
}

/// What `//` offers: the harness's own commands.
pub(super) fn harness_popup_items(app: &AppState, query: &str) -> Vec<PopupItem> {
    let one_line =
        |text: &str| crate::team::report::one_line(&sanitize_terminal_text(text), usize::MAX);
    let query = query.to_lowercase();
    let mut found: Vec<(u32, PopupItem)> = app
        .harness_commands()
        .filter_map(|command| {
            let name = one_line(command.name.trim_start_matches('/'));
            let description = one_line(command.description.as_deref().unwrap_or_default());
            let by_name = score_slash_match(&name.to_lowercase(), &query);
            let by_description = (query.chars().count() >= DESCRIPTION_MATCH_MIN_CHARS
                && description.to_lowercase().contains(&query))
            .then_some(DESCRIPTION_MATCH_SCORE);
            let score = by_name.into_iter().chain(by_description).min()?;
            let hint = one_line(command.hint.as_deref().unwrap_or_default());
            let (label, value) = if hint.is_empty() {
                (format!("//{name}"), format!("//{name}"))
            } else {
                let hint = truncate_display(&hint, HARNESS_HINT_MAX_COLS);
                (format!("//{name} {hint}"), format!("//{name} "))
            };
            let item = PopupItem {
                label,
                value,
                description: (!description.is_empty()).then_some(description),
                badge: None,
            };
            Some((score, item))
        })
        .collect();
    if query.is_empty() {
        // What plugins add, as `plugin:command`, comes after the harness's own.
        found.sort_by_key(|(_, item)| item.value.contains(':'));
    } else {
        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.value.cmp(&b.1.value)));
    }
    found.into_iter().map(|(_, item)| item).collect()
}

/// Whether Enter takes the highlighted `//` command over, as the name typed so far is not it.
pub(super) fn enter_picks_harness_command(app: &AppState) -> bool {
    let typed = app.composer_text.trim();
    let selected = app.slash_popup.get(app.popup_selected);
    typed.starts_with("//")
        && !is_local_slash(typed, &app.plugins)
        && selected.is_some_and(|item| item.value.trim_end() != typed)
}

/// Shows the commands that fit what is typed, or closes the popup.
pub(super) fn refresh_slash_popup(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let Some(query) = app.current_slash_query().map(String::from) else {
        app.slash_popup.clear();
        return;
    };
    app.popup_selected = 0;
    // An answer to what was typed before comes too late.
    app.slash_seq = app.slash_seq.wrapping_add(1);
    if let Some(name) = query.strip_prefix('/') {
        app.slash_popup = harness_popup_items(app, name);
        return;
    }
    // Ours and the cached provider commands at once, then what the bridge knows by now.
    let cached = cached_remote_slash_items(app);
    app.slash_popup = build_slash_popup_items(&query, &app.plugins, &cached);
    if app.session_id.is_empty() {
        return;
    }
    let seq = app.slash_seq;
    let c = client.clone();
    let params = json!({ "sessionId": &app.session_id, "query": query, "cwd": &app.cwd });
    let txc = tx.clone();
    tokio::spawn(async move {
        if let Ok(v) = c.call("slash.list", Some(params)).await {
            let items = v
                .get("items")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|it| {
                            let text = |key: &str| it.get(key).and_then(Value::as_str);
                            let name = text("name")?.trim_start_matches('/');
                            Some(PopupItem {
                                label: format!("/{name}"),
                                value: format!("/{name}"),
                                description: text("description").map(String::from),
                                badge: text("badge").map(String::from),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let _ = txc.send(InternalMsg::SlashList { seq, items });
        }
    });
}

/// Splits `/command argument`. The command is in lower case and keeps its slash.
fn split_slash<'a>(trimmed: &'a str, plugins: &PluginBoard) -> Option<(String, &'a str)> {
    if !trimmed.starts_with('/') {
        return None;
    }
    let (cmd, arg) = trimmed
        .split_once(char::is_whitespace)
        .unwrap_or((trimmed, ""));
    let mut cmd = cmd.to_ascii_lowercase();
    // `//model` is `/model`: what we do ourselves never goes to the harness. Text of more lines is
    // more likely code that begins with a comment.
    let is_ours = cmd.starts_with("//")
        && (lookup_builtin_slash(&cmd[2..]).is_some() || plugins.command(&cmd[1..]).is_some());
    if is_ours && !trimmed.contains('\n') {
        cmd.remove(0);
    }
    Some((cmd, arg.trim()))
}

/// Whether a command that is ours runs at once, also during a turn. None if it is not ours.
fn runs_at_once(trimmed: &str, plugins: &PluginBoard) -> Option<bool> {
    let (cmd, _) = split_slash(trimmed, plugins)?;
    let of_plugin = plugins.command(&cmd).map(|_| true);
    of_plugin.or_else(|| lookup_builtin_slash(&cmd[1..]).map(|spec| spec.immediate))
}

pub(super) fn is_immediate_local_slash(trimmed: &str, plugins: &PluginBoard) -> bool {
    runs_at_once(trimmed, plugins) == Some(true)
}

pub(super) fn is_local_slash(trimmed: &str, plugins: &PluginBoard) -> bool {
    runs_at_once(trimmed, plugins).is_some()
}

/// Puts text typed after a command that takes none back in front of the draft.
fn keep_as_draft(app: &mut AppState, text: &str) {
    if text.is_empty() {
        return;
    }
    let draft = if app.composer_text.is_empty() {
        text.to_string()
    } else {
        format!("{text}\n{}", app.composer_text)
    };
    app.set_composer_text(&draft);
}

pub(super) fn try_handle_local_slash(
    trimmed: &str,
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) -> bool {
    let Some((cmd, arg)) = split_slash(trimmed, &app.plugins) else {
        return false;
    };
    match cmd.as_str() {
        "/exit" | "/quit" => request_quit(app),
        "/team" => run_team_command(arg, app, client, tx),
        "/new" | "/clear" => {
            keep_as_draft(app, arg);
            start_new_session(app, client, tx);
        }
        "/help" => {
            app.overlay = Overlay::Help;
            app.overlay_query.clear();
            app.overlay_selected = 0;
        }
        "/harness" => {
            if arg.is_empty() {
                open_harness_switcher(app, client, tx);
            } else {
                let mut parts = arg.split_whitespace();
                let target = parts.next().unwrap_or(arg).to_string();
                let model = parts.next().map(|model| HarnessDefaultModel {
                    model: model.into(),
                    ..Default::default()
                });
                trigger_switch_harness(app, target, model, app.harness_carry_context, client, tx);
            }
        }
        "/model" => {
            if arg.is_empty() {
                open_model_or_team_picker(app, client, tx);
            } else {
                let (model, effort) = crate::team::tools::split_effort(arg);
                send_model_select(
                    app.session_id.clone(),
                    Some(model.to_string()),
                    effort,
                    None,
                    true,
                    client,
                    tx,
                );
            }
        }
        "/status" => request_status(app, client, tx),
        "/context" | "/autocompact" => open_context_overlay(app),
        "/rename" => handle_rename_command(arg, app, proto, client, tx),
        "/copy" => handle_copy_command(arg, app, proto),
        "/export" => handle_export_command(arg, app),
        "/rewind" | "/undo" => trigger_rewind(app, arg, client, tx),
        "/rollback" => trigger_rollback_command(app, arg),
        "/resume" => {
            if arg.is_empty() {
                open_resume_overlay(app);
            } else if let Some(entry) = history::find_session_for_cwd(arg, &app.cwd) {
                resume_entry(app, entry, client, tx);
            } else if let Some(other) = history::find_session(arg) {
                app.set_toast(format!(
                    "Session {} belongs to another folder ({})",
                    other.session_id,
                    crate::ui::modal::short_cwd_label(&other.cwd)
                ));
            } else {
                app.set_toast(format!("Session not found: {arg}"));
            }
        }
        "/fork" => {
            if !can_leave_session(app) || !can_leave_team(app) {
                return true;
            }
            if app.session_state != SessionState::Live {
                app.set_toast("Session not ready yet");
                return true;
            }
            if persist_session_sync(app).is_err() {
                return true;
            }
            leave_team(app);
            let request = app.begin_session_request();
            let sid = app.session_id.clone();
            let mut params = json!({ "sessionId": &sid, "closeSource": true });
            if !arg.is_empty() {
                params["title"] = Value::String(arg.to_string());
            }
            let c = client.clone();
            let txc = tx.clone();
            tokio::spawn(async move {
                let info = c.call("session.fork", Some(params)).await.and_then(|v| {
                    serde_json::from_value::<SessionInfo>(v).map_err(|e| e.to_string())
                });
                let _ = txc.send(InternalMsg::SessionSwitched {
                    request,
                    info,
                    label: "Forked thread".into(),
                    resume: Some(PendingResumeState::Forked {
                        old_session_id: sid,
                    }),
                });
            });
        }
        "/fast" => {
            let spd = match arg.to_ascii_lowercase().as_str() {
                "off" | "normal" | "default" => "off",
                "ultra" | "ultrafast" => "ultrafast",
                _ => "fast",
            };
            app.speed = if spd == "off" { None } else { Some(spd.into()) };
            app.set_toast(format!("Speed → {spd}"));
            send_model_select(
                app.session_id.clone(),
                None,
                None,
                Some(spd.into()),
                false,
                client,
                tx,
            );
        }
        "/effort" => {
            if app.is_orchestrator() {
                app.set_toast(
                    "Orchestrator presets have fixed effort (use /team for custom roles)",
                );
            } else if arg.is_empty() {
                cycle_effort(app, client, tx);
            } else {
                app.effort = Some(arg.to_string());
                app.set_toast(format!("Effort → {arg}"));
                send_model_select(
                    app.session_id.clone(),
                    None,
                    Some(arg.to_string()),
                    None,
                    false,
                    client,
                    tx,
                );
            }
        }
        "/plan" => {
            keep_as_draft(app, arg);
            if arg.is_empty() || app.permission_mode() != PermissionMode::Plan {
                toggle_plan(app, client, tx);
            }
        }
        "/mode" => {
            if arg.is_empty() {
                open_mode_picker(app);
            } else if let Some(mode) = PermissionMode::parse(arg) {
                choose_mode(app, mode, client, tx);
            } else {
                app.set_toast("Usage: /mode [plan|ask|edits|auto|bypass]");
            }
        }
        "/bypass" => match arg {
            "" => set_bypass_all(app, !app.bypass_all, client),
            "on" => set_bypass_all(app, true, client),
            "off" => set_bypass_all(app, false, client),
            _ => app.set_toast("Usage: /bypass [on|off]"),
        },
        "/compact" => trigger_compact(app, arg, client, tx),
        "/continue" | "/retry" => trigger_continue_turn(app, proto, client, tx),
        "/diff" => open_diff_viewer(app, tx),
        "/doc" => {
            if arg.is_empty() {
                app.set_toast("Usage: /doc <path>");
            } else {
                open_doc_path(app, arg, proto);
            }
        }
        "/bg" => handle_bg_command(arg, app, client, tx),
        "/reload" => trigger_reload_command(arg, app, client, tx),
        "/mcp" => request_mcp(app, client, tx),
        "/skills" | "/skill-doctor" => request_skills(app, client, tx),
        "/rules" => request_rules(app, client, tx),
        "/login" => trigger_login(arg, app, client, tx),
        "/logout" => trigger_logout(arg, app, client, tx),
        "/settings" | "/config" => {
            let plugins = app.settings.plugins.clone();
            handle_settings_command(arg, app, client);
            if app.settings.plugins != plugins {
                let _ = tx.send(InternalMsg::Plugin(PluginMsg::Reload));
            }
        }
        "/plugins" => open_settings_modal_tab(app, SettingsTab::Plugins),
        "/attach" => {
            if arg.is_empty() {
                app.set_toast("Usage: /attach <path>");
            } else {
                let path = crate::ui::attachments::parse_single_path_arg(arg, &app.cwd);
                attach_paths_with_toast(app, vec![path]);
            }
        }
        _ if app.plugins.command(&cmd).is_some() => {
            let arg = arg.into();
            let msg = PluginMsg::Command { name: cmd, arg };
            let _ = tx.send(InternalMsg::Plugin(msg));
        }
        _ => return false,
    }
    true
}

pub(super) fn execute_slash_shortcut(
    cmd: &str,
    app: &mut AppState,
    proto: &mut TerminalProto,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "/attach" || lower == "/doc" {
        app.set_composer_text(&format!("{lower} "));
        app.set_toast(format!("Enter path for {lower} and press Enter"));
        return;
    }
    if is_local_slash(trimmed, &app.plugins) {
        if app.is_running && !is_immediate_local_slash(trimmed, &app.plugins) {
            app.set_toast(format!(
                "Wait for the active turn to finish before running {trimmed}"
            ));
            return;
        }
        dispatch_turn_with_attachments(trimmed.to_string(), Vec::new(), app, proto, client, tx);
        return;
    }
    if app.is_running {
        app.set_toast(format!(
            "Wait for the active turn to finish before running {trimmed}"
        ));
        return;
    }
    dispatch_turn_with_attachments(trimmed.to_string(), Vec::new(), app, proto, client, tx);
}

pub(super) fn execute_help_item(
    id: &str,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    proto: &TerminalProto,
    last_areas: &Option<LayoutAreas>,
) {
    match id {
        "harness" => open_harness_switcher(app, client, tx),
        "model" => open_model_or_team_picker(app, client, tx),
        "effort" => cycle_effort(app, client, tx),
        "fast" => cycle_speed(app, client, tx),
        "mode" => open_mode_picker(app),
        "fold" => toggle_expand_all(app, client, tx),
        "fold-turn" => {
            if let Some(t_idx) = app.focused_turn.or_else(|| app.turns.len().checked_sub(1)) {
                toggle_turn_fold(app, t_idx, client, tx);
            }
        }
        "prev-prompt" => {
            let prompts = last_areas
                .as_ref()
                .map(|a| a.prompt_indices.as_slice())
                .unwrap_or(&[]);
            app.jump_to_prev_prompt(prompts);
        }
        "next-prompt" => {
            let prompts = last_areas
                .as_ref()
                .map(|a| a.prompt_indices.as_slice())
                .unwrap_or(&[]);
            app.jump_to_next_prompt(prompts);
        }
        "jump" => {
            app.overlay = Overlay::TurnJump;
            app.overlay_query.clear();
            app.overlay_selected = 0;
        }
        "find" => {
            app.overlay = Overlay::Find;
            app.overlay_query.clear();
            app.find_matches.clear();
            app.find_idx = 0;
        }
        "diff" => open_diff_viewer(app, tx),
        "bg-terminal" => toggle_bg_terminal_action(app, client, tx),
        "status" => request_status(app, client, tx),
        "context" => open_context_overlay(app),
        "rename" => {
            let prefill = if !app.title.is_empty() && app.title != "eixo" {
                format!("/rename {}", app.title)
            } else {
                "/rename ".into()
            };
            app.set_composer_text(&prefill);
            app.set_toast("Edit session name and press Enter");
        }
        "copy-reply" => handle_copy_command("", app, proto),
        "export" => handle_export_command("", app),
        "rewind" => trigger_rewind(app, "", client, tx),
        "rollback" => trigger_rollback_command(app, ""),
        "mcp" => request_mcp(app, client, tx),
        "skills" => request_skills(app, client, tx),
        "rules" => request_rules(app, client, tx),
        "settings" => open_settings_modal(app),
        "plugins" => open_settings_modal_tab(app, SettingsTab::Plugins),
        "resume" => open_resume_overlay(app),
        "new" => start_new_session(app, client, tx),
        "compact" => trigger_compact(app, "", client, tx),
        "reload" => trigger_reload_command("", app, client, tx),
        "harness-commands" => {
            app.set_composer_text("//");
            refresh_slash_popup(app, client, tx);
        }
        "stash" => stash_or_restore_draft(app),
        "select-all" => app.select_all_composer(),
        "copy" => app.set_toast("Select text with mouse drag or Shift+arrows, then press Ctrl+C"),
        "paste" => spawn_smart_clipboard_paste(tx),
        "quit" => request_quit(app),
        other if other.starts_with('/') => {
            let _ = tx.send(InternalMsg::RunSlash(other.to_string()));
        }
        other => {
            if let Some(command) = help_item_shortcut_target(other).filter(|t| t.starts_with('/')) {
                let _ = tx.send(InternalMsg::RunSlash(command.to_string()));
            }
        }
    }
}
