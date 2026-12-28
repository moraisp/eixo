//! The /status card.

use super::*;

pub(super) fn render_status(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let title = " Session & Daemon Status (/status) ";
    let refresh_lbl = " [r refresh] ";
    let copy_lbl = " [c copy] ";
    let footer_w = refresh_lbl.width() + copy_lbl.width() + " · Esc close".width();

    let kv = |label: &'static str, val: String, val_style: Style| -> Line<'static> {
        Line::from(vec![
            Span::styled(format!(" {label:<16} "), Style::default().fg(t.muted)),
            Span::styled(one_line(&val), val_style),
        ])
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        " Session",
        Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
    )));
    lines.push(kv(
        "Title",
        app.title.clone(),
        Style::default()
            .fg(t.fg_bright)
            .add_modifier(Modifier::BOLD),
    ));
    lines.push(kv(
        "Session ID",
        if app.session_id.is_empty() {
            "connecting…".into()
        } else {
            app.session_id.clone()
        },
        Style::default().fg(t.fg),
    ));
    if let Some(ref nt) = app.native_thread_id {
        lines.push(kv(
            "Native Thread",
            nt.clone(),
            Style::default().fg(t.fg_soft),
        ));
    }
    let total_turns = app.turns.len() + app.hidden_earlier_turns;
    let turns_str = if app.hidden_earlier_turns > 0 {
        format!(
            "{total_turns} ({} visible, {} earlier)",
            app.turns.len(),
            app.hidden_earlier_turns
        )
    } else {
        format!("{total_turns}")
    };
    lines.push(kv(
        "State",
        format!(
            "{} · {} turn{}",
            app.conn_status,
            turns_str,
            if total_turns == 1 { "" } else { "s" }
        ),
        Style::default().fg(if app.is_running { t.yellow } else { t.green }),
    ));
    lines.push(Line::from(""));

    lines.push(Line::from(Span::styled(
        " Harness & Workspace",
        Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
    )));
    let harness_label = if app.display_name.is_empty() {
        app.driver.clone()
    } else {
        format!("{} ({})", app.display_name, app.driver)
    };
    lines.push(kv(
        "Harness",
        harness_label,
        Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
    ));
    let model_slug = app.effective_model_slug();
    let model_name = app.effective_model_name();
    let model_label = if model_slug.is_empty() && model_name.is_empty() {
        "—".into()
    } else if !model_name.is_empty() && !model_slug.is_empty() && model_name != model_slug {
        format!("{model_name} ({model_slug})")
    } else if !model_name.is_empty() {
        model_name
    } else {
        model_slug
    };
    lines.push(kv("Model", model_label, Style::default().fg(t.fg_bright)));
    let effort_lbl = app.effort.as_deref().unwrap_or("default");
    let speed_lbl = app.speed.as_deref().unwrap_or("normal");
    lines.push(kv(
        "Traits / Mode",
        format!(
            "effort={effort_lbl} · speed={speed_lbl} · {}{}",
            app.permission_mode().label(),
            if app.is_lifted() {
                " (bypass is on for all sessions)"
            } else {
                ""
            }
        ),
        Style::default().fg(t.fg_soft),
    ));
    let ws = match app.git_branch.as_deref() {
        Some(br) if !br.is_empty() => format!("{}  ({br})", app.cwd),
        _ => app.cwd.clone(),
    };
    lines.push(kv("Workspace", ws, Style::default().fg(t.fg)));
    let ctx_str = match (app.used_tokens, app.context_window) {
        (Some(u), Some(w)) if w > 0 => format!(
            "{} / {} ({:.0}%)",
            format_tok_short(u),
            format_tok_short(w),
            (u as f64 / w as f64 * 100.0).min(100.0)
        ),
        (Some(u), _) => format!("{} tokens", format_tok_short(u)),
        _ => "—".into(),
    };
    lines.push(kv("Context", ctx_str, Style::default().fg(t.fg_soft)));
    lines.push(Line::from(""));

    lines.push(Line::from(Span::styled(
        " Auth & Bridge Daemon",
        Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
    )));
    if let Some(auth_obj) = app.overlay_data.get("auth") {
        let status = auth_obj
            .get("auth")
            .and_then(|a| a.get("status"))
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let label = auth_obj
            .get("auth")
            .and_then(|a| {
                a.get("label")
                    .or_else(|| a.get("type"))
                    .or_else(|| a.get("account"))
            })
            .and_then(|v| v.as_str());
        let auth_val = match label {
            Some(l) if !l.is_empty() => format!("{status} ({l})"),
            _ => status.to_string(),
        };
        let auth_color = match status {
            "authenticated" => t.green,
            "unauthenticated" => t.red,
            _ => t.yellow,
        };
        lines.push(kv("Auth", auth_val, Style::default().fg(auth_color)));
        if let Some(src) = auth_obj
            .get("envSource")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            lines.push(kv(
                "Key Source",
                src.to_string(),
                Style::default().fg(t.muted),
            ));
        }
        if let Some(hint) = auth_obj
            .get("hint")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            lines.push(kv(
                "Auth Hint",
                hint.to_string(),
                Style::default().fg(t.yellow),
            ));
        }
    } else if app.overlay_data.is_null() {
        lines.push(kv("Auth", "checking…".into(), Style::default().fg(t.muted)));
    }

    let daemon_obj = app.overlay_data.get("daemon");
    let pid = daemon_obj
        .and_then(|d| d.get("pid"))
        .and_then(|v| v.as_u64())
        .map(|n| n as u32)
        .or(app.daemon_pid);
    let uptime = daemon_obj
        .and_then(|d| d.get("uptimeMs"))
        .and_then(|v| v.as_u64())
        .map(format_uptime_ms);
    let pid_line = match (pid, uptime) {
        (Some(p), Some(up)) => format!("pid {p} · up {up}"),
        (Some(p), None) => format!("pid {p}"),
        _ => "connecting…".into(),
    };
    lines.push(kv("Daemon", pid_line, Style::default().fg(t.fg)));
    if let Some(d) = daemon_obj {
        let active = d
            .get("activeSessions")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let warm = d.get("warmHarnesses").and_then(|v| v.as_u64()).unwrap_or(0);
        let reaped = d
            .get("reapedSessions")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        lines.push(kv(
            "Sessions",
            format!("{active} active · {warm} warm · {reaped} reaped"),
            Style::default().fg(t.fg_soft),
        ));
        if let Some(drivers) = d.get("loadedDrivers").and_then(|v| v.as_array()) {
            let names: Vec<&str> = drivers.iter().filter_map(|v| v.as_str()).collect();
            if !names.is_empty() {
                lines.push(kv(
                    "Loaded Drivers",
                    names.join(", "),
                    Style::default().fg(t.muted),
                ));
            }
        }
    }
    let ram = daemon_obj
        .and_then(|d| d.get("cgroupMemoryBytes"))
        .and_then(|v| v.as_u64())
        .or(app.cgroup_memory_bytes);
    if let Some(bytes) = ram {
        lines.push(kv(
            "Cgroup RAM",
            format_compact_bytes(bytes),
            Style::default().fg(t.muted),
        ));
    }
    lines.push(Line::from(""));

    let content_w = title
        .width()
        .max(footer_w)
        .max(lines.iter().map(line_display_width).max().unwrap_or(0));
    let max_w = (((full.width as u32) * 76 / 100) as u16).clamp(50, 82);
    let w = compact_modal_width(full, content_w, 40, max_w);
    let inner_w = w.saturating_sub(2) as usize;
    let body_rows = wrapped_lines_height(&lines, inner_w);
    let max_h = (((full.height as u32) * 84 / 100) as u16).max(12);
    let h = compact_modal_height(full, body_rows + 2, 9, max_h);
    let area = centered_fixed_rect(full, w, h);

    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "Session & Daemon Status",
            badge: Some(("/status", t.muted)),
            border_color: t.cyan,
            header_rows: 0,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );
    let scroll_pos = render_card_body(frame, shell.body, lines, app);

    let mut hits = Vec::new();
    if let Some(foot) = shell.footer {
        let x0 = foot.x;
        let w0 = refresh_lbl.width() as u16;
        push_clamped_hit(
            &mut hits,
            foot,
            Rect {
                x: x0,
                y: foot.y,
                width: w0,
                height: 1,
            },
            UiHit::OverlayRefreshStatus,
        );
        let x1 = x0.saturating_add(w0);
        let w1 = copy_lbl.width() as u16;
        push_clamped_hit(
            &mut hits,
            foot,
            Rect {
                x: x1,
                y: foot.y,
                width: w1,
                height: 1,
            },
            UiHit::OverlayCopyStatus,
        );
        let tail_hint = if scroll_pos.is_some() && foot.width >= 52 {
            " · ↑↓ scroll · Esc close"
        } else if scroll_pos.is_some() && foot.width < 46 {
            " · Esc"
        } else {
            " · Esc close"
        };
        render_modal_footer_spans(
            frame,
            foot,
            vec![
                Span::styled(
                    refresh_lbl,
                    Style::default()
                        .fg(t.cyan)
                        .add_modifier(Modifier::UNDERLINED),
                ),
                Span::styled(
                    copy_lbl,
                    Style::default()
                        .fg(t.green)
                        .add_modifier(Modifier::UNDERLINED),
                ),
                Span::styled(tail_hint, Style::default().fg(t.muted)),
            ],
            scroll_pos,
            t,
        );
    }
    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
