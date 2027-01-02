//! Changing settings from the modal and from /settings.

use super::*;

pub(super) fn open_context_overlay(app: &mut AppState) {
    app.overlay = Overlay::Context;
    app.overlay_selected = 0;
    app.overlay_data = Value::Null;
}

pub(super) fn sync_compaction_config(app: &AppState, client: &BridgeClient) {
    if app.session_id.is_empty() || app.role != PaneRole::Main {
        return;
    }
    let cfg = app.current_compaction_config();
    let idle_mode =
        crate::state::settings::normalize_idle_compaction_mode(&app.settings.idle_compaction_mode);
    let c = client.clone();
    let sid = app.session_id.clone();
    tokio::spawn(async move {
        let _ = c
            .call(
                "session.setCompactionConfig",
                Some(json!({
                    "sessionId": sid,
                    "backgroundCompactionEnabled": cfg.background_compaction,
                    "autoCompactPercent": cfg.auto_compact_percent,
                    "idleCompactionMode": idle_mode,
                })),
            )
            .await;
    });
}

pub(super) fn sync_recovery_config(app: &AppState, client: &BridgeClient) {
    if app.session_id.is_empty() {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let c = client.clone();
    let sid = app.session_id.clone();
    let on_err = app.settings.auto_resume_on_error;
    let max_r =
        crate::state::settings::clamp_auto_resume_max_retries(app.settings.auto_resume_max_retries);
    let on_limit = app.settings.auto_resume_on_usage_limit;
    rt.spawn(async move {
        let _ = c
            .call(
                "session.setRecoveryConfig",
                Some(json!({
                    "sessionId": sid,
                    "autoResumeOnError": on_err,
                    "autoResumeMaxRetries": max_r,
                    "autoResumeOnUsageLimit": on_limit,
                })),
            )
            .await;
    });
}

pub(super) fn toggle_bg_compaction(app: &mut AppState, client: &BridgeClient) {
    let cur = app.current_compaction_config();
    let next = app
        .settings
        .set_background_compaction(&app.driver, !cur.background_compaction);
    let state_lbl = if next.background_compaction {
        "ON"
    } else {
        "OFF"
    };
    match app.save_settings() {
        Ok(()) => app.set_toast(format!(
            "Background compaction → {state_lbl} ({})",
            app.driver
        )),
        Err(e) => app.set_toast(format!(
            "Background compaction → {state_lbl} (save failed: {e})"
        )),
    }
    sync_compaction_config(app, client);
}

pub(super) fn set_auto_compact_percent(app: &mut AppState, pct: Option<u8>, client: &BridgeClient) {
    let next = app.settings.set_auto_compact_percent(&app.driver, pct);
    let disp = match next.auto_compact_percent {
        Some(p) => format!("{p}%"),
        None => "Auto".to_string(),
    };
    match app.save_settings() {
        Ok(()) => app.set_toast(format!("Auto-compact target → {disp} ({})", app.driver)),
        Err(e) => app.set_toast(format!("Auto-compact target → {disp} (save failed: {e})")),
    }
    sync_compaction_config(app, client);
}

pub(super) fn step_auto_compact_percent(app: &mut AppState, delta: i8, client: &BridgeClient) {
    let cur = app.current_compaction_config().auto_compact_percent;
    let next = match cur {
        None => {
            let base = app
                .compact_at_percent()
                .unwrap_or(crate::state::settings::DEFAULT_AUTO_COMPACT_PERCENT)
                as i16;
            let stepped = (base + i16::from(delta)).clamp(
                i16::from(crate::state::settings::MIN_AUTO_COMPACT_PERCENT),
                i16::from(crate::state::settings::MAX_AUTO_COMPACT_PERCENT),
            ) as u8;
            Some(stepped)
        }
        Some(p) => {
            let raw = i16::from(p) + i16::from(delta);
            if raw < i16::from(crate::state::settings::MIN_AUTO_COMPACT_PERCENT)
                || raw > i16::from(crate::state::settings::MAX_AUTO_COMPACT_PERCENT)
            {
                None
            } else {
                Some(raw as u8)
            }
        }
    };
    set_auto_compact_percent(app, next, client);
}

pub(super) fn cycle_auto_compact_percent(app: &mut AppState, client: &BridgeClient) {
    let cur = app.current_compaction_config().auto_compact_percent;
    let presets = crate::state::settings::AUTO_COMPACT_PRESETS;
    let next = match cur {
        None => Some(presets[0]),
        Some(p) => presets.iter().copied().find(|&cand| cand > p),
    };
    set_auto_compact_percent(app, next, client);
}

pub(super) fn open_settings_modal(app: &mut AppState) {
    open_settings_modal_tab(app, SettingsTab::General);
}

pub(super) fn open_settings_modal_tab(app: &mut AppState, tab: SettingsTab) {
    app.overlay = Overlay::Settings;
    app.settings_tab = tab;
    app.settings_capturing_shortcut = None;
    app.settings_editing_text = None;
    app.settings_edit = Default::default();
    app.overlay_query.clear();
    app.overlay_selected = 0;
}

pub(super) fn persist_settings_with_toast(app: &mut AppState, label: &str, value_str: &str) {
    match app.save_settings() {
        Ok(()) => app.set_toast(format!("{label} → {value_str}")),
        Err(e) => app.set_toast(format!("{label} → {value_str} (save failed: {e})")),
    }
}

pub(super) fn step_u64_setting(cur: u64, delta: i8, step: u64, min: u64, max: u64) -> u64 {
    if delta < 0 {
        cur.saturating_sub(step).max(min)
    } else if delta > 0 {
        cur.saturating_add(step).min(max)
    } else if cur >= max {
        min
    } else {
        cur.saturating_add(step).min(max)
    }
}

pub(super) fn step_usize_setting(
    cur: usize,
    delta: i8,
    step: usize,
    min: usize,
    max: usize,
) -> usize {
    if delta < 0 {
        cur.saturating_sub(step).max(min)
    } else if delta > 0 {
        cur.saturating_add(step).min(max)
    } else if cur >= max {
        min
    } else {
        cur.saturating_add(step).min(max)
    }
}

pub(super) fn adjust_setting_by_id(
    app: &mut AppState,
    id: SettingId,
    delta: i8,
    client: &BridgeClient,
) {
    match id {
        SettingId::CompactThoughts => {
            app.settings.compact_thoughts = !app.settings.compact_thoughts;
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Compact thoughts", &val);
        }
        SettingId::QuickReturnSecs => {
            let cur = clamp_quick_return_secs(app.settings.quick_return_secs);
            app.settings.quick_return_secs = step_u64_setting(
                cur,
                delta,
                5,
                0,
                crate::state::settings::MAX_QUICK_RETURN_SECS,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Quick-return Esc window", &val);
        }
        SettingId::DoubleEscForceMs => {
            let cur = clamp_double_esc_force_ms(app.settings.double_esc_force_ms);
            app.settings.double_esc_force_ms = step_u64_setting(
                cur,
                delta,
                100,
                crate::state::settings::MIN_DOUBLE_ESC_FORCE_MS,
                crate::state::settings::MAX_DOUBLE_ESC_FORCE_MS,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Double-Esc force window", &val);
        }
        SettingId::VisibleWorkItems => {
            let cur = clamp_visible_work_items(app.settings.visible_work_items);
            app.settings.visible_work_items = step_usize_setting(
                cur,
                delta,
                1,
                crate::state::settings::MIN_VISIBLE_WORK_ITEMS,
                crate::state::settings::MAX_VISIBLE_WORK_ITEMS,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Visible work items", &val);
        }
        SettingId::CollapsedPromptLines => {
            let cur = clamp_collapsed_prompt_lines(app.settings.collapsed_prompt_lines);
            app.settings.collapsed_prompt_lines = step_usize_setting(
                cur,
                delta,
                1,
                0,
                crate::state::settings::MAX_COLLAPSED_PROMPT_LINES,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Fold long prompts after", &val);
        }
        SettingId::StickyPrompts => {
            app.settings.sticky_prompts = !app.settings.sticky_prompts;
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Sticky prompt bars", &val);
        }
        SettingId::CollapsePasteLines => {
            let cur = clamp_collapse_paste_lines(app.settings.collapse_paste_lines);
            app.settings.collapse_paste_lines = step_usize_setting(
                cur,
                delta,
                1,
                0,
                crate::state::settings::MAX_COLLAPSE_PASTE_LINES,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Collapse pasted blocks", &val);
        }
        SettingId::ResumeWindowTurns => {
            let cur = clamp_resume_window_turns(app.settings.resume_window_turns);
            app.settings.resume_window_turns = step_usize_setting(
                cur,
                delta,
                5,
                crate::state::settings::MIN_RESUME_WINDOW_TURNS_SETTING,
                crate::state::settings::MAX_RESUME_WINDOW_TURNS_SETTING,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "In-memory turn window", &val);
        }
        SettingId::MaxCachedImages => {
            let cur = clamp_max_cached_images(app.settings.max_cached_images);
            app.settings.max_cached_images = step_usize_setting(
                cur,
                delta,
                2,
                crate::state::settings::MIN_MAX_CACHED_IMAGES,
                crate::state::settings::MAX_MAX_CACHED_IMAGES,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Cached terminal images", &val);
        }
        SettingId::MediaMaxPngKb => {
            let cur = clamp_media_max_png_kb(app.settings.media_max_png_kb);
            app.settings.media_max_png_kb = step_usize_setting(
                cur,
                delta,
                40,
                crate::state::settings::MIN_MEDIA_MAX_PNG_KB,
                crate::state::settings::MAX_MEDIA_MAX_PNG_KB,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Max image payload", &val);
        }
        SettingId::MediaMaxEdgePx => {
            let cur = clamp_media_max_edge_px(app.settings.media_max_edge_px) as usize;
            app.settings.media_max_edge_px = step_usize_setting(
                cur,
                delta,
                128,
                crate::state::settings::MIN_MEDIA_MAX_EDGE_PX as usize,
                crate::state::settings::MAX_MEDIA_MAX_EDGE_PX as usize,
            ) as u32;
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Max image resolution", &val);
        }
        SettingId::AttachmentMaxEdgePx => {
            let presets = crate::state::settings::ATTACHMENT_MAX_EDGE_PRESETS;
            let cur = crate::state::settings::clamp_attachment_max_edge_px(
                app.settings.attachment_max_edge_px,
            );
            let next = if delta == 0 {
                presets
                    .iter()
                    .copied()
                    .find(|&p| p > cur)
                    .unwrap_or(presets[0])
            } else if delta < 0 {
                presets
                    .iter()
                    .rev()
                    .copied()
                    .find(|&p| p < cur)
                    .unwrap_or(*presets.last().unwrap_or(&2000))
            } else {
                presets
                    .iter()
                    .copied()
                    .find(|&p| p > cur)
                    .unwrap_or(presets[0])
            };
            app.settings.attachment_max_edge_px = next;
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Attached image max edge", &val);
        }
        SettingId::VideoPreviewFps => {
            let cur = clamp_video_preview_fps(app.settings.video_preview_fps) as usize;
            app.settings.video_preview_fps = step_usize_setting(
                cur,
                delta,
                1,
                crate::state::settings::MIN_VIDEO_PREVIEW_FPS as usize,
                crate::state::settings::MAX_VIDEO_PREVIEW_FPS as usize,
            ) as u8;
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Video preview FPS", &val);
        }
        SettingId::VideoMaxFrameKb => {
            let cur = clamp_video_max_frame_kb(app.settings.video_max_frame_kb);
            app.settings.video_max_frame_kb = step_usize_setting(
                cur,
                delta,
                8,
                crate::state::settings::MIN_VIDEO_MAX_FRAME_KB,
                crate::state::settings::MAX_VIDEO_MAX_FRAME_KB,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Max video frame size", &val);
        }
        SettingId::MediaMinVisibleRows => {
            let cur = clamp_media_min_visible_rows(app.settings.media_min_visible_rows) as usize;
            app.settings.media_min_visible_rows = step_usize_setting(
                cur,
                delta,
                1,
                crate::state::settings::MIN_MEDIA_MIN_VISIBLE_ROWS as usize,
                crate::state::settings::MAX_MEDIA_MIN_VISIBLE_ROWS as usize,
            ) as u16;
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Image scroll min rows", &val);
        }
        SettingId::MediaResyncDelayMs => {
            let cur = clamp_media_resync_delay_ms(app.settings.media_resync_delay_ms);
            app.settings.media_resync_delay_ms = step_u64_setting(
                cur,
                delta,
                30,
                crate::state::settings::MIN_MEDIA_RESYNC_DELAY_MS,
                crate::state::settings::MAX_MEDIA_RESYNC_DELAY_MS,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "SSH/mobile media resync", &val);
        }
        SettingId::MouseScrollLines => {
            let cur = clamp_mouse_scroll_lines(app.settings.mouse_scroll_lines) as usize;
            app.settings.mouse_scroll_lines = step_usize_setting(
                cur,
                delta,
                1,
                crate::state::settings::MIN_MOUSE_SCROLL_LINES as usize,
                crate::state::settings::MAX_MOUSE_SCROLL_LINES as usize,
            ) as u16;
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Mouse scroll speed", &val);
        }
        SettingId::AutoCopyOnSelection => {
            app.settings.auto_copy_on_selection = !app.settings.auto_copy_on_selection;
            let val = if app.settings.auto_copy_on_selection {
                "true"
            } else {
                "false"
            };
            persist_settings_with_toast(app, "Auto-copy on selection", val);
        }
        SettingId::ToastDurationSecs => {
            let cur = clamp_toast_duration_secs(app.settings.toast_duration_secs);
            app.settings.toast_duration_secs = step_u64_setting(
                cur,
                delta,
                1,
                crate::state::settings::MIN_TOAST_DURATION_SECS,
                crate::state::settings::MAX_TOAST_DURATION_SECS,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Toast duration", &val);
        }
        SettingId::AutoDedupSkills => {
            app.settings.auto_dedup_skills = !app.settings.auto_dedup_skills;
            let val = if app.settings.auto_dedup_skills {
                "true"
            } else {
                "false"
            };
            persist_settings_with_toast(app, "Auto-dedup duplicate skills", val);
        }
        SettingId::LeanAgentMedia => {
            app.settings.lean_agent_media = !app.settings.lean_agent_media;
            let val = if app.settings.lean_agent_media {
                "true"
            } else {
                "false"
            };
            persist_settings_with_toast(app, "Small media for Antigravity", val);
        }
        SettingId::BackgroundTaskHook => {
            if delta == 0 {
                app.settings_editing_text = Some((
                    "background_task_hook".into(),
                    app.settings.background_task_hook.clone(),
                ));
            }
        }
        SettingId::BackgroundTaskHookAuto => {
            app.settings.background_task_hook_auto = !app.settings.background_task_hook_auto;
            let val = if app.settings.background_task_hook_auto {
                "true"
            } else {
                "false"
            };
            persist_settings_with_toast(app, "Auto-run bg task hook", val);
        }
        SettingId::BgTerminalMaxLines => {
            let cur = clamp_bg_terminal_max_lines(app.settings.bg_terminal_max_lines);
            app.settings.bg_terminal_max_lines = step_usize_setting(
                cur,
                delta,
                2,
                crate::state::settings::MIN_BG_TERMINAL_MAX_LINES,
                crate::state::settings::MAX_BG_TERMINAL_MAX_LINES,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Bg terminal height", &val);
        }
        SettingId::SubagentHook => {
            if delta == 0 {
                app.settings_editing_text =
                    Some(("subagent_hook".into(), app.settings.subagent_hook.clone()));
            }
        }
        SettingId::SubagentHookAuto => {
            app.settings.subagent_hook_auto = !app.settings.subagent_hook_auto;
            let val = if app.settings.subagent_hook_auto {
                "true"
            } else {
                "false"
            };
            persist_settings_with_toast(app, "Auto-run subagent hook", val);
        }
        SettingId::OpenTextInModal => {
            app.settings.open_text_in_modal = !app.settings.open_text_in_modal;
            let val = if app.settings.open_text_in_modal {
                "true"
            } else {
                "false"
            };
            persist_settings_with_toast(app, "Open text/md in TUI modal", val);
        }
        SettingId::OpenHook => {
            if delta == 0 {
                app.settings_editing_text =
                    Some(("open_hook".into(), app.settings.open_hook.clone()));
            }
        }
        SettingId::SecretHook => {
            if delta == 0 {
                app.settings_editing_text =
                    Some(("secret_hook".into(), app.settings.secret_hook.clone()));
            }
        }
        SettingId::OpenHookTimeoutMs => {
            let cur = app.settings.open_hook_timeout_ms;
            let step: i64 = if delta == 0 {
                200
            } else {
                (delta as i64) * 100
            };
            let next = if delta == 0 && cur >= crate::state::settings::MAX_OPEN_HOOK_TIMEOUT_MS {
                crate::state::settings::MIN_OPEN_HOOK_TIMEOUT_MS
            } else {
                crate::state::settings::clamp_open_hook_timeout_ms(
                    (cur as i64 + step).max(crate::state::settings::MIN_OPEN_HOOK_TIMEOUT_MS as i64)
                        as u64,
                )
            };
            app.settings.open_hook_timeout_ms = next;
            persist_settings_with_toast(app, "Open hook wait timeout", &format!("{next}ms"));
        }
        SettingId::OpenFallback => {
            let modes = crate::state::settings::OPEN_FALLBACK_MODES;
            let cur = crate::state::settings::normalize_open_fallback(&app.settings.open_fallback);
            let idx = modes.iter().position(|&m| m == cur).unwrap_or(0);
            let next_idx = if delta < 0 {
                (idx + modes.len() - 1) % modes.len()
            } else {
                (idx + 1) % modes.len()
            };
            app.settings.open_fallback = modes[next_idx].to_string();
            persist_settings_with_toast(app, "Fallback when hook unset", modes[next_idx]);
        }
        SettingId::BackgroundCompaction => {
            toggle_bg_compaction(app, client);
        }
        SettingId::AutoCompactPercent => {
            let step = if delta < 0 { -5 } else { 5 };
            if delta == 0 {
                cycle_auto_compact_percent(app, client);
            } else {
                step_auto_compact_percent(app, step, client);
            }
        }
        SettingId::TitleGenerationMode => {
            let modes = crate::state::settings::TITLE_GENERATION_MODES;
            let cur = crate::state::settings::normalize_title_generation_mode(
                &app.settings.title_generation_mode,
            );
            let idx = modes.iter().position(|&m| m == cur).unwrap_or(0);
            let next_idx = if delta < 0 {
                (idx + modes.len() - 1) % modes.len()
            } else {
                (idx + 1) % modes.len()
            };
            app.settings.title_generation_mode = modes[next_idx].to_string();
            persist_settings_with_toast(app, "Fallback title generation", modes[next_idx]);
        }
        SettingId::IdleCompactionMode => {
            let modes = crate::state::settings::IDLE_COMPACTION_MODES;
            let cur = crate::state::settings::normalize_idle_compaction_mode(
                &app.settings.idle_compaction_mode,
            );
            let idx = modes.iter().position(|&m| m == cur).unwrap_or(0);
            let next_idx = if delta < 0 {
                (idx + modes.len() - 1) % modes.len()
            } else {
                (idx + 1) % modes.len()
            };
            app.settings.idle_compaction_mode = modes[next_idx].to_string();
            persist_settings_with_toast(app, "Cache-expiry idle compact", modes[next_idx]);
            sync_compaction_config(app, client);
        }
        SettingId::AutoResumeOnError => {
            app.settings.auto_resume_on_error = !app.settings.auto_resume_on_error;
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Auto-resume on network error", &val);
            sync_recovery_config(app, client);
        }
        SettingId::AutoResumeMaxRetries => {
            let cur = crate::state::settings::clamp_auto_resume_max_retries(
                app.settings.auto_resume_max_retries,
            );
            let step = if delta > 0 {
                if cur < 10 {
                    1
                } else if cur < 60 {
                    5
                } else {
                    10
                }
            } else if cur <= 10 {
                1
            } else if cur <= 60 {
                5
            } else {
                10
            };
            app.settings.auto_resume_max_retries = step_usize_setting(
                cur,
                delta,
                step,
                crate::state::settings::MIN_AUTO_RESUME_MAX_RETRIES,
                crate::state::settings::MAX_AUTO_RESUME_MAX_RETRIES,
            );
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Auto-resume max retries", &val);
            sync_recovery_config(app, client);
        }
        SettingId::AutoResumeOnUsageLimit => {
            app.settings.auto_resume_on_usage_limit = !app.settings.auto_resume_on_usage_limit;
            let (val, _) = setting_value_display(app, id);
            persist_settings_with_toast(app, "Auto-resume on quota reset", &val);
            sync_recovery_config(app, client);
        }
        SettingId::DefaultModel => {
            let has_saved = app
                .settings
                .default_model_for(&app.driver, app.acp_agent_id.as_deref())
                .is_some();
            if has_saved && delta <= 0 {
                app.settings
                    .clear_default_model(&app.driver, app.acp_agent_id.as_deref());
                persist_settings_with_toast(app, "Default model (harness)", "Provider default");
            } else if !app.model.trim().is_empty() && app.model != "default" {
                let eff = if app.is_orchestrator() {
                    None
                } else {
                    app.effort.clone()
                };
                app.settings.set_default_model(
                    &app.driver,
                    app.acp_agent_id.as_deref(),
                    HarnessDefaultModel {
                        model: app.model.clone(),
                        effort: eff,
                        speed: app.speed.clone(),
                    },
                );
                let (val, _) = setting_value_display(app, id);
                persist_settings_with_toast(app, "Default model (harness)", &val);
            } else {
                app.set_toast("Use Model Picker (Alt+M → ★ Default) to set a default model");
            }
        }
        SettingId::TeamExecutor => {
            if app.settings.team_executor.is_some() && delta <= 0 {
                set_team_executor(app, None);
            } else {
                app.set_toast("Use the Team tab of the Model Picker (Alt+M, Tab) to set it");
            }
        }
        SettingId::Team(key) => {
            if let Some(knob) = app.settings.knob(key) {
                knob.step(delta);
            }
            save_knob(app, key, client);
        }
    }
}

fn save_knob(app: &mut AppState, key: &'static str, client: &BridgeClient) {
    let label = SETTINGS_ITEMS
        .iter()
        .find(|item| item.key == key)
        .map_or(key, |item| item.label);
    let (mut value, _) = setting_value_display(app, SettingId::Team(key));
    if key == "default_permission_mode" {
        // The bar goes on showing the mode of the open session.
        value.push_str(", for new sessions");
    }
    persist_settings_with_toast(app, label, &value);
    if key == "permission_bypass_all" {
        set_bypass_all(app, app.settings.permission_bypass_all, client);
    } else if PERMISSION_KNOBS.contains(&key) {
        send_permissions(permission_params(app), client);
    }
}

/// Saves the command of `secret_hook`, which the daemon runs.
pub(super) fn save_secret_hook(app: &mut AppState, command: &str, client: &BridgeClient) {
    app.settings.secret_hook = command.trim().to_string();
    let (value, _) = setting_value_display(app, SettingId::SecretHook);
    persist_settings_with_toast(app, "Secret prompt hook", &value);
    send_permissions(permission_params(app), client);
}

pub(super) fn parse_bool_setting(val: Option<&str>, current: bool) -> Result<bool, String> {
    match val {
        None | Some("toggle") => Ok(!current),
        Some("true" | "on" | "1" | "yes") => Ok(true),
        Some("false" | "off" | "0" | "no") => Ok(false),
        Some(other) => Err(format!("Invalid value '{other}' (use true|false)")),
    }
}

pub(super) fn handle_settings_command(arg: &str, app: &mut AppState, client: &BridgeClient) {
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        open_settings_modal(app);
        return;
    }
    let (key_raw, raw_rest) = match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim()),
        None => (trimmed, ""),
    };
    let key = key_raw.to_ascii_lowercase();
    if run_look_command(&key.replace('-', "_"), raw_rest, app) {
        return;
    }
    let val = (!raw_rest.is_empty()).then(|| {
        raw_rest
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    });
    match key.as_str() {
        "shortcuts" | "keys" | "keybindings" => {
            open_settings_modal_tab(app, SettingsTab::Shortcuts);
        }
        "general" => {
            open_settings_modal_tab(app, SettingsTab::General);
        }
        "compact_thoughts" | "compact-thoughts" | "compact" => {
            match parse_bool_setting(val.as_deref(), app.settings.compact_thoughts) {
                Ok(next) => {
                    app.settings.compact_thoughts = next;
                    persist_settings_with_toast(
                        app,
                        "Compact thoughts",
                        if next { "true" } else { "false" },
                    );
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "sticky_prompts" | "sticky-prompts" | "sticky" => {
            match parse_bool_setting(val.as_deref(), app.settings.sticky_prompts) {
                Ok(next) => {
                    app.settings.sticky_prompts = next;
                    persist_settings_with_toast(
                        app,
                        "Sticky prompt bars",
                        if next { "true" } else { "false" },
                    );
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "quick_return_secs" | "quick-return-secs" | "quick_return" => {
            let parsed = match val.as_deref() {
                Some("off" | "false") => Ok(0u64),
                Some(v) => v.trim_end_matches('s').parse::<u64>().map_err(|_| ()),
                None => Err(()),
            };
            match parsed {
                Ok(secs) => {
                    app.settings.quick_return_secs = clamp_quick_return_secs(secs);
                    let (d, _) = setting_value_display(app, SettingId::QuickReturnSecs);
                    persist_settings_with_toast(app, "Quick-return Esc window", &d);
                }
                Err(()) => app.set_toast("Usage: /settings quick_return_secs <0..120|off>"),
            }
        }
        "double_esc_force_ms" | "double-esc-force-ms" => {
            match val
                .as_deref()
                .and_then(|v| v.trim_end_matches("ms").parse::<u64>().ok())
            {
                Some(ms) => {
                    app.settings.double_esc_force_ms = clamp_double_esc_force_ms(ms);
                    let (d, _) = setting_value_display(app, SettingId::DoubleEscForceMs);
                    persist_settings_with_toast(app, "Double-Esc force window", &d);
                }
                None => app.set_toast("Usage: /settings double_esc_force_ms <200..3000>"),
            }
        }
        "visible_work_items" | "visible-work-items" => {
            match val.as_deref().and_then(|v| v.parse::<usize>().ok()) {
                Some(n) => {
                    app.settings.visible_work_items = clamp_visible_work_items(n);
                    let (d, _) = setting_value_display(app, SettingId::VisibleWorkItems);
                    persist_settings_with_toast(app, "Visible work items", &d);
                }
                None => app.set_toast("Usage: /settings visible_work_items <1..25>"),
            }
        }
        "collapsed_prompt_lines" | "collapsed-prompt-lines" => {
            let parsed = match val.as_deref() {
                Some("off" | "false") => Some(0usize),
                Some(v) => v.parse::<usize>().ok(),
                None => None,
            };
            match parsed {
                Some(n) => {
                    app.settings.collapsed_prompt_lines = clamp_collapsed_prompt_lines(n);
                    let (d, _) = setting_value_display(app, SettingId::CollapsedPromptLines);
                    persist_settings_with_toast(app, "Fold long prompts after", &d);
                }
                None => app.set_toast("Usage: /settings collapsed_prompt_lines <0..30|off>"),
            }
        }
        "collapse_paste_lines" | "collapse-paste-lines" => {
            let parsed = match val.as_deref() {
                Some("off" | "false") => Some(0usize),
                Some(v) => v.parse::<usize>().ok(),
                None => None,
            };
            match parsed {
                Some(n) => {
                    app.settings.collapse_paste_lines = clamp_collapse_paste_lines(n);
                    let (d, _) = setting_value_display(app, SettingId::CollapsePasteLines);
                    persist_settings_with_toast(app, "Collapse pasted blocks", &d);
                }
                None => app.set_toast("Usage: /settings collapse_paste_lines <0..50|off>"),
            }
        }
        "resume_window_turns" | "resume-window-turns" => {
            match val.as_deref().and_then(|v| v.parse::<usize>().ok()) {
                Some(n) => {
                    app.settings.resume_window_turns = clamp_resume_window_turns(n);
                    let (d, _) = setting_value_display(app, SettingId::ResumeWindowTurns);
                    persist_settings_with_toast(app, "In-memory turn window", &d);
                }
                None => app.set_toast("Usage: /settings resume_window_turns <5..200>"),
            }
        }
        "max_cached_images" | "max-cached-images" => {
            match val.as_deref().and_then(|v| v.parse::<usize>().ok()) {
                Some(n) => {
                    app.settings.max_cached_images = clamp_max_cached_images(n);
                    let (d, _) = setting_value_display(app, SettingId::MaxCachedImages);
                    persist_settings_with_toast(app, "Cached terminal images", &d);
                }
                None => app.set_toast("Usage: /settings max_cached_images <2..64>"),
            }
        }
        "media_max_png_kb" | "media-max-png-kb" => {
            match val.as_deref().and_then(|v| {
                v.trim_end_matches("kb")
                    .trim_end_matches("KB")
                    .parse::<usize>()
                    .ok()
            }) {
                Some(kb) => {
                    app.settings.media_max_png_kb = clamp_media_max_png_kb(kb);
                    let (d, _) = setting_value_display(app, SettingId::MediaMaxPngKb);
                    persist_settings_with_toast(app, "Max image payload", &d);
                }
                None => app.set_toast("Usage: /settings media_max_png_kb <60..1500>"),
            }
        }
        "media_max_edge_px" | "media-max-edge-px" => {
            match val
                .as_deref()
                .and_then(|v| v.trim_end_matches("px").parse::<u32>().ok())
            {
                Some(px) => {
                    app.settings.media_max_edge_px = clamp_media_max_edge_px(px);
                    let (d, _) = setting_value_display(app, SettingId::MediaMaxEdgePx);
                    persist_settings_with_toast(app, "Max image resolution", &d);
                }
                None => app.set_toast("Usage: /settings media_max_edge_px <400..2048>"),
            }
        }
        "attachment_max_edge_px" | "attachment-max-edge-px" => {
            let parsed = match val.as_deref() {
                Some("off" | "false") => Some(0u32),
                Some(v) => v.trim_end_matches("px").parse::<u32>().ok(),
                None => None,
            };
            match parsed {
                Some(px) => {
                    app.settings.attachment_max_edge_px =
                        crate::state::settings::clamp_attachment_max_edge_px(px);
                    let (d, _) = setting_value_display(app, SettingId::AttachmentMaxEdgePx);
                    persist_settings_with_toast(app, "Attached image max edge", &d);
                }
                None => app.set_toast("Usage: /settings attachment_max_edge_px <512..4096|off>"),
            }
        }
        "video_preview_fps" | "video-preview-fps" => {
            match val
                .as_deref()
                .and_then(|v| v.trim_end_matches("fps").parse::<u8>().ok())
            {
                Some(fps) => {
                    app.settings.video_preview_fps = clamp_video_preview_fps(fps);
                    let (d, _) = setting_value_display(app, SettingId::VideoPreviewFps);
                    persist_settings_with_toast(app, "Video preview FPS", &d);
                }
                None => app.set_toast("Usage: /settings video_preview_fps <2..12>"),
            }
        }
        "video_max_frame_kb" | "video-max-frame-kb" => {
            match val.as_deref().and_then(|v| {
                v.trim_end_matches("kb")
                    .trim_end_matches("KB")
                    .parse::<usize>()
                    .ok()
            }) {
                Some(kb) => {
                    app.settings.video_max_frame_kb = clamp_video_max_frame_kb(kb);
                    let (d, _) = setting_value_display(app, SettingId::VideoMaxFrameKb);
                    persist_settings_with_toast(app, "Max video frame size", &d);
                }
                None => app.set_toast("Usage: /settings video_max_frame_kb <24..180>"),
            }
        }
        "media_min_visible_rows" | "media-min-visible-rows" => {
            match val.as_deref().and_then(|v| v.parse::<u16>().ok()) {
                Some(r) => {
                    app.settings.media_min_visible_rows = clamp_media_min_visible_rows(r);
                    let (d, _) = setting_value_display(app, SettingId::MediaMinVisibleRows);
                    persist_settings_with_toast(app, "Image scroll min rows", &d);
                }
                None => app.set_toast("Usage: /settings media_min_visible_rows <1..8>"),
            }
        }
        "media_resync_delay_ms" | "media-resync-delay-ms" => {
            match val
                .as_deref()
                .and_then(|v| v.trim_end_matches("ms").parse::<u64>().ok())
            {
                Some(ms) => {
                    app.settings.media_resync_delay_ms = clamp_media_resync_delay_ms(ms);
                    let (d, _) = setting_value_display(app, SettingId::MediaResyncDelayMs);
                    persist_settings_with_toast(app, "SSH/mobile media resync", &d);
                }
                None => app.set_toast("Usage: /settings media_resync_delay_ms <60..1000>"),
            }
        }
        "mouse_scroll_lines" | "mouse-scroll-lines" => {
            match val.as_deref().and_then(|v| v.parse::<u16>().ok()) {
                Some(n) => {
                    app.settings.mouse_scroll_lines = clamp_mouse_scroll_lines(n);
                    let (d, _) = setting_value_display(app, SettingId::MouseScrollLines);
                    persist_settings_with_toast(app, "Mouse scroll speed", &d);
                }
                None => app.set_toast("Usage: /settings mouse_scroll_lines <1..12>"),
            }
        }
        "auto_copy_on_selection" | "auto-copy-on-selection" | "auto_copy" | "auto-copy" => {
            match parse_bool_setting(val.as_deref(), app.settings.auto_copy_on_selection) {
                Ok(next) => {
                    app.settings.auto_copy_on_selection = next;
                    persist_settings_with_toast(
                        app,
                        "Auto-copy on selection",
                        if next { "true" } else { "false" },
                    );
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "toast_duration_secs" | "toast-duration-secs" => {
            match val
                .as_deref()
                .and_then(|v| v.trim_end_matches('s').parse::<u64>().ok())
            {
                Some(secs) => {
                    app.settings.toast_duration_secs = clamp_toast_duration_secs(secs);
                    let (d, _) = setting_value_display(app, SettingId::ToastDurationSecs);
                    persist_settings_with_toast(app, "Toast duration", &d);
                }
                None => app.set_toast("Usage: /settings toast_duration_secs <1..15>"),
            }
        }
        "auto_dedup_skills" | "auto-dedup-skills" | "dedup_skills" => {
            match parse_bool_setting(val.as_deref(), app.settings.auto_dedup_skills) {
                Ok(next) => {
                    app.settings.auto_dedup_skills = next;
                    persist_settings_with_toast(
                        app,
                        "Auto-dedup duplicate skills",
                        if next { "true" } else { "false" },
                    );
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "lean_agent_media" | "lean-agent-media" => {
            match parse_bool_setting(val.as_deref(), app.settings.lean_agent_media) {
                Ok(next) => {
                    app.settings.lean_agent_media = next;
                    persist_settings_with_toast(
                        app,
                        "Small media for Antigravity",
                        if next { "true" } else { "false" },
                    );
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "background_task_hook" | "background-task-hook" | "bg_hook" | "bg-hook" => {
            if raw_rest.is_empty() {
                let cur = app.settings.background_task_hook.trim();
                if cur.is_empty() {
                    app.set_toast("Background task hook: Built-in (set via /settings background_task_hook <cmd>)");
                } else {
                    app.set_toast(format!("Background task hook: {cur}"));
                }
            } else if matches!(
                raw_rest.to_ascii_lowercase().as_str(),
                "off" | "clear" | "none" | "builtin" | "built-in"
            ) {
                app.settings.background_task_hook.clear();
                persist_settings_with_toast(app, "Background task hook", "Built-in");
            } else {
                app.settings.background_task_hook = raw_rest.to_string();
                let (d, _) = setting_value_display(app, SettingId::BackgroundTaskHook);
                persist_settings_with_toast(app, "Background task hook", &d);
            }
        }
        "background_task_hook_auto"
        | "background-task-hook-auto"
        | "bg_hook_auto"
        | "bg-hook-auto" => {
            match parse_bool_setting(val.as_deref(), app.settings.background_task_hook_auto) {
                Ok(next) => {
                    app.settings.background_task_hook_auto = next;
                    persist_settings_with_toast(
                        app,
                        "Auto-run bg task hook",
                        if next { "true" } else { "false" },
                    );
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "bg_terminal_max_lines" | "bg-terminal-max-lines" => {
            match val.as_deref().and_then(|v| v.parse::<usize>().ok()) {
                Some(n) => {
                    app.settings.bg_terminal_max_lines = clamp_bg_terminal_max_lines(n);
                    let (d, _) = setting_value_display(app, SettingId::BgTerminalMaxLines);
                    persist_settings_with_toast(app, "Bg terminal height", &d);
                }
                None => app.set_toast("Usage: /settings bg_terminal_max_lines <4..30>"),
            }
        }
        "subagent_hook" | "subagent-hook" | "agent_hook" | "agent-hook" => {
            if raw_rest.is_empty() {
                let cur = app.settings.subagent_hook.trim();
                if cur.is_empty() {
                    app.set_toast(
                        "Subagent viewer hook: Built-in (set via /settings subagent_hook <cmd>)",
                    );
                } else {
                    app.set_toast(format!("Subagent viewer hook: {cur}"));
                }
            } else if matches!(
                raw_rest.to_ascii_lowercase().as_str(),
                "off" | "clear" | "none" | "builtin" | "built-in"
            ) {
                app.settings.subagent_hook.clear();
                persist_settings_with_toast(app, "Subagent viewer hook", "Built-in");
            } else {
                app.settings.subagent_hook = raw_rest.to_string();
                let (d, _) = setting_value_display(app, SettingId::SubagentHook);
                persist_settings_with_toast(app, "Subagent viewer hook", &d);
            }
        }
        "subagent_hook_auto" | "subagent-hook-auto" | "agent_hook_auto" | "agent-hook-auto" => {
            match parse_bool_setting(val.as_deref(), app.settings.subagent_hook_auto) {
                Ok(next) => {
                    app.settings.subagent_hook_auto = next;
                    persist_settings_with_toast(
                        app,
                        "Auto-run subagent hook",
                        if next { "true" } else { "false" },
                    );
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "open_text_in_modal" | "open-text-in-modal" => {
            match parse_bool_setting(val.as_deref(), app.settings.open_text_in_modal) {
                Ok(next) => {
                    app.settings.open_text_in_modal = next;
                    persist_settings_with_toast(
                        app,
                        "Open text/md in TUI modal",
                        if next { "true" } else { "false" },
                    );
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "open_hook" | "open-hook" => {
            if raw_rest.is_empty() {
                let cur = app.settings.open_hook.trim();
                if cur.is_empty() {
                    app.set_toast(
                        "External open hook: Built-in (set via /settings open_hook <cmd>)",
                    );
                } else {
                    app.set_toast(format!("External open hook: {cur}"));
                }
            } else if matches!(
                raw_rest.to_ascii_lowercase().as_str(),
                "off" | "clear" | "none" | "builtin" | "built-in"
            ) {
                app.settings.open_hook.clear();
                persist_settings_with_toast(app, "External open hook", "Built-in");
            } else {
                app.settings.open_hook = raw_rest.to_string();
                let (d, _) = setting_value_display(app, SettingId::OpenHook);
                persist_settings_with_toast(app, "External open hook", &d);
            }
        }
        "open_hook_timeout_ms" | "open-hook-timeout-ms" => {
            match val
                .as_deref()
                .and_then(|v| v.trim_end_matches("ms").parse::<u64>().ok())
            {
                Some(ms) => {
                    let clamped = crate::state::settings::clamp_open_hook_timeout_ms(ms);
                    app.settings.open_hook_timeout_ms = clamped;
                    persist_settings_with_toast(
                        app,
                        "Open hook wait timeout",
                        &format!("{clamped}ms"),
                    );
                }
                None => app.set_toast("Usage: /settings open_hook_timeout_ms <100-10000>"),
            }
        }
        "open_fallback" | "open-fallback" => match val.as_deref() {
            Some(v)
                if matches!(
                    v.to_ascii_lowercase().as_str(),
                    "auto"
                        | "tui_modal"
                        | "tui-modal"
                        | "tui"
                        | "modal"
                        | "never_host"
                        | "host_os"
                        | "host-os"
                        | "host"
                        | "local"
                ) =>
            {
                let norm = crate::state::settings::normalize_open_fallback(v);
                app.settings.open_fallback = norm.clone();
                persist_settings_with_toast(app, "Fallback when hook unset", &norm);
            }
            _ => app.set_toast("Usage: /settings open_fallback <auto|tui_modal|host_os>"),
        },
        "background_compaction" | "background-compaction" => {
            let cur = app.current_compaction_config().background_compaction;
            match parse_bool_setting(val.as_deref(), cur) {
                Ok(next) => {
                    if next != cur {
                        toggle_bg_compaction(app, client);
                    } else {
                        app.set_toast(format!(
                            "Background compaction already {}",
                            if next { "ON" } else { "OFF" }
                        ));
                    }
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "auto_compact_percent" | "auto-compact-percent" => match val.as_deref() {
            Some(v)
                if matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "auto" | "default" | "off" | "none" | "0"
                ) =>
            {
                set_auto_compact_percent(app, None, client);
            }
            Some(v) => match v.trim().trim_end_matches('%').parse::<u8>() {
                Ok(pct) => set_auto_compact_percent(app, Some(pct), client),
                Err(_) => app.set_toast("Usage: /settings auto_compact_percent <auto|20..95>"),
            },
            None => app.set_toast("Usage: /settings auto_compact_percent <auto|20..95>"),
        },
        "title_generation_mode" | "title-generation-mode" | "title_gen" => match val.as_deref() {
            Some(v)
                if matches!(
                    v.to_ascii_lowercase().as_str(),
                    "cheap" | "heuristic" | "off" | "none" | "local"
                ) =>
            {
                let norm = crate::state::settings::normalize_title_generation_mode(v);
                app.settings.title_generation_mode = norm.clone();
                persist_settings_with_toast(app, "Fallback title generation", &norm);
            }
            _ => app.set_toast("Usage: /settings title_generation_mode <cheap|heuristic>"),
        },
        "idle_compaction_mode" | "idle-compaction-mode" | "idle_compact" => match val.as_deref() {
            Some(v)
                if matches!(
                    v.to_ascii_lowercase().as_str(),
                    "off"
                        | "false"
                        | "none"
                        | "disabled"
                        | "on_return"
                        | "on-return"
                        | "onreturn"
                        | "before_cache_expires"
                        | "before-cache-expires"
                        | "beforecacheexpires"
                        | "auto"
                ) =>
            {
                let norm = crate::state::settings::normalize_idle_compaction_mode(v);
                app.settings.idle_compaction_mode = norm.clone();
                persist_settings_with_toast(app, "Cache-expiry idle compact", &norm);
                sync_compaction_config(app, client);
            }
            _ => app.set_toast(
                "Usage: /settings idle_compaction_mode <on_return|before_cache_expires|off>",
            ),
        },
        "auto_resume_on_error" | "auto-resume-on-error" | "auto_resume" => {
            match parse_bool_setting(val.as_deref(), app.settings.auto_resume_on_error) {
                Ok(next) => {
                    app.settings.auto_resume_on_error = next;
                    persist_settings_with_toast(
                        app,
                        "Auto-resume on network error",
                        if next { "true" } else { "false" },
                    );
                    sync_recovery_config(app, client);
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "auto_resume_max_retries" | "auto-resume-max-retries" | "max_retries" => {
            let parsed = match val.as_deref() {
                Some("off" | "false") => Ok(0usize),
                Some(v) => v.parse::<usize>().map_err(|_| ()),
                None => Err(()),
            };
            match parsed {
                Ok(n) => {
                    app.settings.auto_resume_max_retries =
                        crate::state::settings::clamp_auto_resume_max_retries(n);
                    let (d, _) = setting_value_display(app, SettingId::AutoResumeMaxRetries);
                    persist_settings_with_toast(app, "Auto-resume max retries", &d);
                    sync_recovery_config(app, client);
                }
                Err(()) => app.set_toast("Usage: /settings auto_resume_max_retries <0..120|off>"),
            }
        }
        "auto_resume_on_usage_limit" | "auto-resume-on-usage-limit" | "auto_resume_quota" => {
            match parse_bool_setting(val.as_deref(), app.settings.auto_resume_on_usage_limit) {
                Ok(next) => {
                    app.settings.auto_resume_on_usage_limit = next;
                    persist_settings_with_toast(
                        app,
                        "Auto-resume on quota reset",
                        if next { "true" } else { "false" },
                    );
                    sync_recovery_config(app, client);
                }
                Err(msg) => app.set_toast(msg),
            }
        }
        "team_executor" | "team-executor" => {
            let mut words = raw_rest.split_whitespace();
            let harness = words.next().map(str::to_ascii_lowercase);
            match harness.as_deref() {
                None => {
                    let (value, _) = setting_value_display(app, SettingId::TeamExecutor);
                    app.set_toast(format!("Team executor: {value}"));
                }
                Some("clear" | "reset" | "none" | "off" | "default") => {
                    set_team_executor(app, None)
                }
                Some(name) => {
                    let known = HARNESS_LIST.iter().find(|(key, _, short)| {
                        *key != "acpRegistry"
                            && (key.eq_ignore_ascii_case(name) || short.eq_ignore_ascii_case(name))
                    });
                    match known {
                        Some((driver, _, _)) => {
                            let executor = TeamExecutor {
                                driver: driver.to_string(),
                                model: words.next().map(String::from),
                                effort: words.next().map(String::from),
                            };
                            set_team_executor(app, Some(executor));
                        }
                        None => app.set_toast(
                            "Usage: /settings team_executor <harness> [model] [effort] | clear",
                        ),
                    }
                }
            }
        }
        "default_model" | "default-model" => match raw_rest {
            "" => {
                let (d, _) = setting_value_display(app, SettingId::DefaultModel);
                app.set_toast(format!("Default model ({}): {d}", app.driver));
            }
            v if matches!(
                v.to_ascii_lowercase().as_str(),
                "clear" | "reset" | "none" | "off" | "default"
            ) =>
            {
                app.settings
                    .clear_default_model(&app.driver, app.acp_agent_id.as_deref());
                persist_settings_with_toast(app, "Default model (harness)", "Provider default");
            }
            v => {
                let mut tokens = v.split_whitespace();
                let first = tokens.next().unwrap_or("");
                let second = tokens.next().map(str::to_string);
                let candidate = if first.eq_ignore_ascii_case("current") {
                    let eff = if app.is_orchestrator() {
                        None
                    } else {
                        second.or_else(|| app.effort.clone())
                    };
                    HarnessDefaultModel {
                        model: app.model.clone(),
                        effort: eff,
                        speed: app.speed.clone(),
                    }
                } else if let Some((m, e)) = first.split_once(':') {
                    HarnessDefaultModel {
                        model: m.to_string(),
                        effort: Some(e.to_string()),
                        speed: None,
                    }
                } else {
                    HarnessDefaultModel {
                        model: first.to_string(),
                        effort: second,
                        speed: None,
                    }
                };
                if app
                    .settings
                    .set_default_model(&app.driver, app.acp_agent_id.as_deref(), candidate)
                    .is_some()
                {
                    let (d, _) = setting_value_display(app, SettingId::DefaultModel);
                    persist_settings_with_toast(app, "Default model (harness)", &d);
                } else {
                    app.set_toast("Usage: /settings default_model <slug [effort]|current|clear>");
                }
            }
        },
        "secret_hook" | "secret-hook" => match raw_rest.to_ascii_lowercase().as_str() {
            "" => {
                let (value, _) = setting_value_display(app, SettingId::SecretHook);
                app.set_toast(format!("Secret prompt hook: {value}"));
            }
            "off" | "clear" | "none" | "builtin" | "built-in" => save_secret_hook(app, "", client),
            _ => save_secret_hook(app, raw_rest, client),
        },
        _ => {
            let key = key.replace('-', "_");
            let mut knobs = TEAM_KNOBS
                .iter()
                .chain(PERMISSION_KNOBS)
                .chain(SESSION_KNOBS);
            let known = knobs.find(|k| **k == key);
            let Some((&key, knob)) = known.zip(app.settings.knob(&key)) else {
                app.set_toast(format!(
                    "Unknown setting '{key}' — open /settings to configure"
                ));
                return;
            };
            match knob.parse(val.as_deref()) {
                Ok(()) => save_knob(app, key, client),
                Err(usage) => app.set_toast(format!("Usage: /settings {key} {usage}")),
            }
        }
    }
}
