//! Requests for account, usage, MCP and skill data, and the actions on them.

use super::*;

pub(super) fn trigger_login(
    arg: &str,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let trimmed = arg.trim();
    if trimmed.eq_ignore_ascii_case("cancel") || trimmed.eq_ignore_ascii_case("stop") {
        let Some(flow_id) = app.active_auth_flow_id.clone() else {
            app.set_toast("No active sign-in flow to cancel.");
            return;
        };
        let c = client.clone();
        let driver = app.driver.clone();
        let sid = app.session_id.clone();
        let txc = tx.clone();
        tokio::spawn(async move {
            let res = c
                .call(
                    "auth.cancel",
                    Some(json!({ "driver": driver, "flowId": flow_id, "sessionId": sid })),
                )
                .await;
            let _ = txc.send(InternalMsg::AuthResult(res));
        });
        return;
    }
    let driver = if trimmed.is_empty() {
        app.driver.clone()
    } else {
        trimmed.to_string()
    };
    app.last_auth_url = None;
    app.set_toast(format!("Starting sign-in for {driver}…"));
    let c = client.clone();
    let sid = app.session_id.clone();
    let cwd = app.cwd.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let res = c
            .call(
                "auth.start",
                Some(json!({ "driver": driver, "sessionId": sid, "cwd": cwd })),
            )
            .await;
        let _ = txc.send(InternalMsg::AuthResult(res));
    });
}

pub(super) fn trigger_logout(
    arg: &str,
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let trimmed = arg.trim();
    let driver = if trimmed.is_empty() {
        app.driver.clone()
    } else {
        trimmed.to_string()
    };
    app.set_toast(format!("Signing out of {driver}…"));
    let c = client.clone();
    let sid = app.session_id.clone();
    let cwd = app.cwd.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let res = c
            .call(
                "auth.logout",
                Some(json!({ "driver": driver, "sessionId": sid, "cwd": cwd })),
            )
            .await;
        let _ = txc.send(InternalMsg::AuthResult(res));
    });
}

pub(super) fn request_drivers_list(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    fresh: bool,
) {
    if (app.drivers_loading && !fresh) || app.role != PaneRole::Main {
        return;
    }
    app.drivers_loading = true;
    let c = client.clone();
    let cwd = app.cwd.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let params = json!({ "probe": true, "cwd": cwd, "fresh": fresh });
        let res = c.call("driver.list", Some(params)).await.map(|v| {
            v.get("drivers")
                .and_then(|arr| serde_json::from_value::<Vec<DriverAvailability>>(arr.clone()).ok())
                .unwrap_or_default()
        });
        let _ = txc.send(InternalMsg::DriversListed(res));
    });
}

pub(super) fn open_harness_switcher(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.overlay = Overlay::Picker(PickerTab::Harness);
    app.overlay_query.clear();
    let items = filtered_harnesses_for_app(app, "");
    app.overlay_selected = items
        .iter()
        .position(|(k, _, _)| *k == app.picker_driver())
        .unwrap_or(0);
    if app.configured_harnesses.is_none() {
        request_drivers_list(app, client, tx, false);
    }
}

pub(super) fn request_status(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.overlay = Overlay::Status;
    app.card_scroll = 0;
    app.overlay_data = Value::Null;
    let c = client.clone();
    let driver = app.driver.clone();
    let cwd = app.cwd.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let daemon = c.call("daemon.info", None).await.ok();
        let auth = c
            .call("auth.status", Some(json!({ "driver": driver, "cwd": cwd })))
            .await
            .ok();
        let _ = txc.send(InternalMsg::StatusInfo { daemon, auth });
    });
}

pub(super) fn request_mcp(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.overlay = Overlay::Mcp;
    app.overlay_query.clear();
    app.overlay_selected = 0;
    app.overlay_data = Value::Null;
    let c = client.clone();
    let sid = app.session_id.clone();
    let cwd = app.cwd.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let params = if sid.is_empty() {
            json!({ "cwd": cwd })
        } else {
            json!({ "sessionId": sid, "cwd": cwd })
        };
        let _ = txc.send(InternalMsg::McpList(c.call("mcp.list", Some(params)).await));
    });
}

pub(super) fn request_skills(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.overlay = Overlay::Skills;
    app.overlay_query.clear();
    app.overlay_selected = 0;
    app.overlay_data = Value::Null;
    app.skills_filter_mode = false;
    app.skills_scope_tab = SkillScopeTab::All;
    app.skills_confirm = None;
    app.skills_busy = None;
    let c = client.clone();
    let sid = app.session_id.clone();
    let cwd = app.cwd.clone();
    let auto_dedup = app.settings.auto_dedup_skills;
    let txc = tx.clone();
    tokio::spawn(async move {
        let params = if sid.is_empty() {
            json!({ "cwd": cwd, "autoDedup": auto_dedup })
        } else {
            json!({ "sessionId": sid, "cwd": cwd, "autoDedup": auto_dedup })
        };
        let _ = txc.send(InternalMsg::SkillsList(
            c.call("skills.list", Some(params)).await,
        ));
    });
}

pub(super) fn open_skill_delete_confirm(app: &mut AppState) {
    let skills = filtered_skill_views(app);
    let Some(sk) = skills.get(app.overlay_selected) else {
        return;
    };
    if !sk.can_delete {
        app.set_toast(format!("Cannot delete {} ({})", sk.name, sk.delete_label));
        return;
    }
    app.skills_filter_mode = false;
    app.skills_confirm = Some(SkillConfirmState {
        skill_id: sk.id.clone(),
        skill_name: sk.name.clone(),
        kind: SkillConfirmKind::Delete,
        ok_focused: false, // safe default: Cancel
    });
}

pub(super) fn open_skill_dedup_confirm(app: &mut AppState) {
    let skills = filtered_skill_views(app);
    let Some(sk) = skills.get(app.overlay_selected) else {
        return;
    };
    if !sk.can_dedup {
        app.set_toast(format!(
            "{} is already canonical in .agents (or externally managed)",
            sk.name
        ));
        return;
    }
    app.skills_filter_mode = false;
    let default_global = sk.scope != "local";
    app.skills_confirm = Some(SkillConfirmState {
        skill_id: sk.id.clone(),
        skill_name: sk.name.clone(),
        kind: SkillConfirmKind::Dedup {
            target_global: default_global,
        },
        ok_focused: true, // non-destructive consolidation
    });
}

pub(super) fn open_skill_dedup_all_confirm(app: &mut AppState) {
    let count = skills_to_dedup(app).len();
    if count == 0 {
        app.set_toast("All eligible skills are already canonical in .agents");
        return;
    }
    app.skills_filter_mode = false;
    app.skills_confirm = Some(SkillConfirmState {
        skill_id: String::new(),
        skill_name: format!("{count} skills"),
        kind: SkillConfirmKind::DedupAll,
        ok_focused: true,
    });
}

pub(super) fn execute_skill_confirm(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let Some(confirm) = app.skills_confirm.take() else {
        return;
    };
    let c = client.clone();
    let sid = app.session_id.clone();
    let cwd = app.cwd.clone();
    let txc = tx.clone();
    match confirm.kind {
        SkillConfirmKind::Delete => {
            app.skills_busy = Some(format!("Deleting {}…", confirm.skill_name));
            tokio::spawn(async move {
                let mut params = json!({ "cwd": cwd, "id": confirm.skill_id });
                if !sid.is_empty() {
                    params["sessionId"] = json!(sid);
                }
                let _ = txc.send(InternalMsg::SkillsActionDone(
                    c.call("skills.delete", Some(params)).await,
                ));
            });
        }
        SkillConfirmKind::Dedup { target_global } => {
            app.skills_busy = Some(format!("Moving {} → .agents…", confirm.skill_name));
            let target_scope = if target_global { "global" } else { "local" };
            tokio::spawn(async move {
                let mut params = json!({
                    "cwd": cwd,
                    "id": confirm.skill_id,
                    "targetScope": target_scope,
                });
                if !sid.is_empty() {
                    params["sessionId"] = json!(sid);
                }
                let _ = txc.send(InternalMsg::SkillsActionDone(
                    c.call("skills.dedup", Some(params)).await,
                ));
            });
        }
        SkillConfirmKind::DedupAll => {
            app.skills_busy = Some("Consolidating skills → .agents…".into());
            tokio::spawn(async move {
                let mut params = json!({ "cwd": cwd });
                if !sid.is_empty() {
                    params["sessionId"] = json!(sid);
                }
                let _ = txc.send(InternalMsg::SkillsActionDone(
                    c.call("skills.dedupAll", Some(params)).await,
                ));
            });
        }
    }
}

pub(super) fn trigger_skill_toggle(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    scope: &'static str,
) {
    let skills = filtered_skill_views(app);
    let Some(sk) = skills.get(app.overlay_selected) else {
        return;
    };
    let name = sk.name.clone();
    let verb = if sk.disabled { "Enabling" } else { "Disabling" };
    app.skills_busy = Some(format!("{verb} {name}…"));
    let c = client.clone();
    let sid = app.session_id.clone();
    let cwd = app.cwd.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let mut params = json!({ "cwd": cwd, "name": name, "scope": scope });
        if !sid.is_empty() {
            params["sessionId"] = json!(sid);
        }
        let _ = txc.send(InternalMsg::SkillsActionDone(
            c.call("skills.toggle", Some(params)).await,
        ));
    });
}

pub(super) fn trigger_skill_update(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let skills = filtered_skill_views(app);
    let Some(sk) = skills.get(app.overlay_selected) else {
        return;
    };
    if sk.update_kind == "none" {
        app.set_toast(format!(
            "{} has no tracked remote source (install via npx skills to enable updates)",
            sk.name
        ));
        return;
    }
    if sk.update_kind == "system" {
        app.set_toast(format!("{} is OS-managed — update via Omarchy", sk.name));
        return;
    }
    app.skills_busy = Some(format!("Updating {}…", sk.name));
    let c = client.clone();
    let sid = app.session_id.clone();
    let cwd = app.cwd.clone();
    let id = sk.id.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let mut params = json!({ "cwd": cwd, "id": id });
        if !sid.is_empty() {
            params["sessionId"] = json!(sid);
        }
        let _ = txc.send(InternalMsg::SkillsActionDone(
            c.call("skills.update", Some(params)).await,
        ));
    });
}

pub(super) fn trigger_skills_check_updates(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.skills_busy = Some("Checking remote updates…".into());
    let c = client.clone();
    let sid = app.session_id.clone();
    let cwd = app.cwd.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let mut params = json!({ "cwd": cwd });
        if !sid.is_empty() {
            params["sessionId"] = json!(sid);
        }
        let _ = txc.send(InternalMsg::SkillsCheckDone(
            c.call("skills.checkUpdates", Some(params)).await,
        ));
    });
}

pub(super) fn trigger_skills_refresh_usage(
    app: &mut AppState,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    app.skills_busy = Some("Scanning local logs…".into());
    let c = client.clone();
    let sid = app.session_id.clone();
    let cwd = app.cwd.clone();
    let txc = tx.clone();
    tokio::spawn(async move {
        let mut params = json!({ "cwd": cwd });
        if !sid.is_empty() {
            params["sessionId"] = json!(sid);
        }
        let _ = txc.send(InternalMsg::SkillsList(
            c.call("skills.refreshUsage", Some(params)).await,
        ));
    });
}

pub(super) fn toggle_mcp_server(
    app: &AppState,
    idx: usize,
    toggle_deferred: bool,
    client: &BridgeClient,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let servers = filtered_mcp_servers(app);
    if let Some((name, enabled, deferred, _)) = servers.get(idx).cloned() {
        let c = client.clone();
        let sid = app.session_id.clone();
        let txc = tx.clone();
        let mut params = json!({ "sessionId": sid, "cwd": app.cwd, "name": name, "persist": true });
        if toggle_deferred {
            params["deferred"] = json!(!deferred);
        } else {
            params["enabled"] = json!(!enabled);
        }
        tokio::spawn(async move {
            let _ = txc.send(InternalMsg::McpList(
                c.call("mcp.toggle", Some(params)).await,
            ));
        });
    }
}
