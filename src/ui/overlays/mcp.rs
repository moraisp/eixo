//! The MCP server list.

use super::*;

pub fn filtered_mcp_servers(app: &AppState) -> Vec<(String, bool, bool, String)> {
    let q = app.overlay_query.trim().to_lowercase();
    let Some(arr) = app.overlay_data.get("servers").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|s| {
            let name = s.get("name")?.as_str()?.to_string();
            if !q.is_empty() && !name.to_lowercase().contains(&q) {
                return None;
            }
            let enabled = s.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            let deferred = s.get("deferred").and_then(|v| v.as_bool()).unwrap_or(false);
            let sources = s
                .get("sources")
                .and_then(|v| v.as_array())
                .map(|xs| {
                    xs.iter()
                        .filter_map(|x| x.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            Some((name, enabled, deferred, sources))
        })
        .collect()
}

pub(super) fn render_mcp(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let servers = filtered_mcp_servers(app);
    let total = app
        .overlay_data
        .get("servers")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(servers.len());
    let is_filtering = !app.overlay_query.trim().is_empty();
    let empty = if total > 0 {
        "No matching MCP servers."
    } else {
        "No MCP servers configured."
    };
    let badge_txt = if is_filtering {
        format!("{} / {total}", servers.len())
    } else {
        "/mcp".to_string()
    };
    let badge_fg = if is_filtering && !servers.is_empty() {
        t.cyan
    } else {
        t.muted
    };
    let natural_name_w = servers
        .iter()
        .map(|(name, ..)| name.width())
        .max()
        .unwrap_or(10)
        .clamp(8, 22);
    let max_row_w = if app.overlay_data.is_null() {
        "  Loading MCP servers…".width()
    } else if servers.is_empty() {
        2 + empty.width()
    } else {
        servers
            .iter()
            .map(|(_, _, deferred, sources)| {
                let mode_w = if *deferred {
                    "[deferred]".width()
                } else {
                    "[direct]".width()
                };
                9 + natural_name_w + mode_w + 4 + sources.width()
            })
            .max()
            .unwrap_or(32)
    };
    let min_hint_w = " Click toggle · [mode] deferred · Tab · Esc".width();
    let content_w = (" MCP Servers ".width() + badge_txt.width() + 6)
        .max(min_hint_w)
        .max(max_row_w);
    let max_w = (((full.width as u32) * 76 / 100) as u16).clamp(48, 82);
    let list_rows = servers.len().clamp(1, 14);
    let max_h = (((full.height as u32) * 74 / 100) as u16).max(8);
    let w = compact_modal_width(full, content_w, 38, max_w);
    let h = compact_modal_height(full, 1 + 1 + list_rows + 1 + 1, 7, max_h);
    let area = centered_fixed_rect(full, w, h);

    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "MCP Servers",
            badge: Some((&badge_txt, badge_fg)),
            border_color: t.cyan,
            header_rows: 1,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );

    if let Some(hdr) = shell.header {
        render_modal_search(frame, hdr, &app.overlay_query, "Filter MCP servers…", t);
    }

    let list_area = shell.body;
    let mut hits = Vec::new();
    let mut win_start = 0usize;
    let mut win_end = 0usize;
    if app.overlay_data.is_null() {
        render_modal_empty(frame, list_area, "Loading MCP servers…", t);
    } else if servers.is_empty() {
        render_modal_empty(frame, list_area, empty, t);
    } else {
        let sel_idx = app.overlay_selected.min(servers.len().saturating_sub(1));
        let (start, end) = window_slice(servers.len(), sel_idx, list_area.height as usize);
        win_start = start;
        win_end = end;
        for (offset, (name, enabled, deferred, sources)) in servers[start..end].iter().enumerate() {
            let i = start + offset;
            let y = list_area.y.saturating_add(offset as u16);
            let is_sel = i == sel_idx;
            let chrome = modal_row_chrome(is_sel, *enabled, t.cyan, t);
            let chk = checkbox(*enabled);
            let chk_fg = if *enabled { t.green } else { t.muted };
            let mode = if *deferred { "deferred" } else { "direct" };
            let mode_tag = format!("[{mode}]");
            let max_name_w = (list_area.width as usize)
                .saturating_sub(7 + mode_tag.width())
                .clamp(4, natural_name_w);
            let name_disp = truncate_display(name, max_name_w);
            let name_pad = max_name_w.saturating_sub(name_disp.width());
            let prefix_w = 2 + chk.width() + max_name_w + 1;

            push_clamped_hit(
                &mut hits,
                list_area,
                Rect {
                    x: list_area.x,
                    y,
                    width: list_area.width,
                    height: 1,
                },
                UiHit::OverlayItem(i),
            );
            let badge_x = list_area.x.saturating_add(prefix_w as u16);
            let badge_w = mode_tag.width() as u16;
            push_clamped_hit(
                &mut hits,
                list_area,
                Rect {
                    x: badge_x,
                    y,
                    width: badge_w,
                    height: 1,
                },
                UiHit::OverlayToggleMcpDeferred(i),
            );

            let name_style = if is_sel {
                Style::default()
                    .fg(t.fg_bright)
                    .bg(chrome.bg)
                    .add_modifier(Modifier::BOLD)
            } else if *enabled {
                Style::default().fg(t.fg_bright).bg(chrome.bg)
            } else {
                Style::default().fg(t.fg_soft).bg(chrome.bg)
            };
            let mode_style = if *deferred {
                Style::default()
                    .fg(t.yellow)
                    .bg(chrome.bg)
                    .add_modifier(Modifier::UNDERLINED)
            } else {
                Style::default()
                    .fg(t.cyan)
                    .bg(chrome.bg)
                    .add_modifier(Modifier::UNDERLINED)
            };
            let mut spans = vec![
                chrome.rail,
                Span::styled(
                    chk,
                    Style::default()
                        .fg(chk_fg)
                        .bg(chrome.bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("{name_disp}{} ", " ".repeat(name_pad)), name_style),
                Span::styled(mode_tag, mode_style),
            ];
            let rem_w = (list_area.width as usize).saturating_sub(prefix_w + badge_w as usize + 3);
            if !sources.is_empty() && rem_w >= 3 {
                spans.push(Span::styled(
                    format!("  {}", truncate_display(sources, rem_w)),
                    Style::default().fg(t.muted).bg(chrome.bg),
                ));
            }
            let spans = highlight_modal_spans(spans, 2, &app.overlay_query, t);
            render_padded_row(
                frame,
                Rect {
                    x: list_area.x,
                    y,
                    width: list_area.width,
                    height: 1,
                },
                spans,
                chrome.bg,
            );
        }
    }

    if let Some(foot) = shell.footer {
        let mcp_hint = if foot.width < 50 {
            " Click · [mode] · Tab · Esc"
        } else if foot.width < 66 {
            " Click toggle · [mode] · Tab/Alt+D · Esc"
        } else {
            " Click toggle · [mode] deferred · Tab/Alt+D · Esc"
        };
        render_modal_footer_hint(
            frame,
            foot,
            mcp_hint,
            ModalScrollPos::from_window(app.overlay_selected, servers.len(), win_start, win_end),
            t,
        );
    }
    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
