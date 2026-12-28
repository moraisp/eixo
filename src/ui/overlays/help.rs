//! The help menu, and which shortcut or command each entry stands for.

use super::*;

pub const HELP_MENU_ITEMS: &[(&str, &str, &str)] = &[
    ("harness", "Alt+A", "Switch harness"),
    ("model", "Alt+M", "Model, effort & speed picker"),
    ("effort", "Alt+E", "Cycle reasoning effort"),
    ("fast", "Alt+F", "Toggle fast / ultrafast speed"),
    ("mode", "Shift+Tab", "Next permission mode"),
    ("bypass", "/bypass", "Bypass permissions in all sessions"),
    ("fold", "Ctrl+T", "Fold / expand all thoughts & tools"),
    ("prev-prompt", "Alt+PgUp", "Previous prompt (also Alt+Up)"),
    ("next-prompt", "Alt+PgDn", "Next prompt (also Alt+Down)"),
    ("jump", "Ctrl+G", "Jump to turn"),
    ("find", "Ctrl+F", "Find in thread"),
    ("diff", "Ctrl+O", "Open diff viewer"),
    ("bg-terminal", "Alt+B", "Toggle background task terminal"),
    (
        "status",
        "/status",
        "Session, harness, auth & daemon status",
    ),
    ("context", "/context", "Context usage & auto-compaction"),
    ("rename", "/rename", "Rename current session"),
    ("copy-reply", "/copy", "Copy last reply (/copy code | all)"),
    ("export", "/export", "Export conversation to Markdown"),
    ("rewind", "/rewind", "Roll back last N turns (/undo)"),
    (
        "rollback",
        "/rollback",
        "Roll back last N turns and files (2-step confirm)",
    ),
    (
        "continue",
        "/continue",
        "Continue interrupted or failed turn (/retry)",
    ),
    ("harness-commands", "//", "The harness's own commands"),
    ("mcp", "/mcp", "MCP servers"),
    ("skills", "/skills", "Skills browser"),
    ("rules", "/rules", "Standing instructions for agents"),
    ("settings", "/settings", "Configure TUI settings"),
    ("plugins", "/plugins", "Turn plugins on and off"),
    ("resume", "/resume", "Resume saved session"),
    ("new", "/new", "Start a new session (/clear)"),
    ("compact", "/compact", "Compact thread context"),
    ("reload", "/reload", "Hot-reload TUI & bridge"),
    ("stash", "Ctrl+S", "Stash / restore draft"),
    ("quit", "Ctrl+D", "Quit cleanly"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpMenuEntry {
    pub id: String,
    pub key: String,
    pub label: String,
}

/// Builtin slash commands that do not already map 1:1 to a `BUILTIN_SHORTCUTS` entry,
/// exposed in the Settings -> Shortcuts tab so users can bind shortcuts to any `/command`.
pub const BINDABLE_SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/status", "Session, harness, auth & daemon status"),
    ("/login", "Sign in to the active harness"),
    ("/logout", "Sign out of the active harness"),
    ("/context", "Context usage & auto-compaction"),
    ("/settings", "Configure TUI settings"),
    ("/plugins", "Turn plugins on and off"),
    ("/mcp", "Toggle session MCP servers"),
    ("/skills", "Browse & invoke merged skills"),
    ("/rules", "Standing instructions for agents"),
    ("/resume", "Resume saved session"),
    ("/new", "Start a new session (/clear)"),
    ("/fork", "Fork current conversation"),
    ("/compact", "Compact thread context"),
    ("/rewind", "Roll back last turn (/undo)"),
    (
        "/rollback",
        "Roll back last turn and files (2-step confirm)",
    ),
    ("/continue", "Continue interrupted or failed turn (/retry)"),
    ("/copy", "Copy last reply (/copy code | all)"),
    ("/export", "Export conversation to Markdown"),
    ("/rename", "Rename current session"),
    ("/attach", "Attach local image or document"),
    ("/doc", "Open file or Markdown doc drawer"),
    ("/bg", "Open or close background task terminal"),
    ("/plan", "Plan mode on, or back to the mode before"),
    ("/mode", "Choose the permission mode"),
    ("/bypass", "Bypass permissions in all sessions"),
    ("/team", "Team mode: harness and model of the executors"),
    ("/reload", "Hot-reload TUI & bridge"),
];

pub fn help_item_shortcut_target(id: &str) -> Option<&'static str> {
    match id {
        "harness" => Some("harness"),
        "model" => Some("model"),
        "effort" => Some("effort"),
        "fast" => Some("fast"),
        "mode" => Some("mode"),
        "bypass" => Some("/bypass"),
        "fold" => Some("fold"),
        "fold-turn" => Some("fold-turn"),
        "prev-prompt" => Some("prev-prompt"),
        "next-prompt" => Some("next-prompt"),
        "jump" => Some("jump"),
        "find" => Some("find"),
        "diff" => Some("diff"),
        "bg-terminal" => Some("bg-terminal"),
        "stash" => Some("stash"),
        "select-all" => Some("select-all"),
        "copy" => Some("copy"),
        "cut" => Some("cut"),
        "newline" => Some("newline"),
        "paste" => Some("paste"),
        "quit" => Some("quit"),
        "status" => Some("/status"),
        "context" => Some("/context"),
        "rename" => Some("/rename"),
        "copy-reply" => Some("/copy"),
        "export" => Some("/export"),
        "rewind" => Some("/rewind"),
        "rollback" => Some("/rollback"),
        "continue" => Some("/continue"),
        "mcp" => Some("/mcp"),
        "skills" => Some("/skills"),
        "rules" => Some("/rules"),
        "settings" => Some("/settings"),
        "plugins" => Some("/plugins"),
        "resume" => Some("/resume"),
        "new" => Some("/new"),
        "compact" => Some("/compact"),
        "reload" => Some("/reload"),
        "team" => Some("/team"),
        _ => None,
    }
}

pub fn build_help_menu_entries(app: &AppState) -> Vec<HelpMenuEntry> {
    let mut out = Vec::with_capacity(HELP_MENU_ITEMS.len() + 8);
    let mut covered_slashes = std::collections::HashSet::<String>::new();

    for &(id, fallback_key, base_label) in HELP_MENU_ITEMS {
        let (key, label) = if let Some(target_id) = help_item_shortcut_target(id) {
            if target_id.starts_with('/') {
                covered_slashes.insert(target_id.to_string());
                if let Some(combo) = resolve_shortcut_for_target(
                    target_id,
                    &app.settings.shortcuts,
                    &app.plugins.commands,
                ) {
                    let lbl = if base_label.contains(target_id) {
                        base_label.to_string()
                    } else {
                        format!("{base_label} ({target_id})")
                    };
                    (combo, lbl)
                } else {
                    (target_id.to_string(), base_label.to_string())
                }
            } else {
                if let Some(spec) = lookup_builtin_shortcut(target_id) {
                    if let Some(slash) = spec.slash_cmd {
                        covered_slashes.insert(slash.to_string());
                    }
                }
                let live_key = resolve_shortcut_for_target(
                    target_id,
                    &app.settings.shortcuts,
                    &app.plugins.commands,
                )
                .or_else(|| {
                    lookup_builtin_shortcut(target_id).and_then(|s| s.slash_cmd.map(String::from))
                })
                .unwrap_or_else(|| "—".to_string());
                (live_key, base_label.to_string())
            }
        } else {
            (fallback_key.to_string(), base_label.to_string())
        };
        out.push(HelpMenuEntry {
            id: id.to_string(),
            key,
            label,
        });
    }

    for command in &app.plugins.commands {
        covered_slashes.insert(command.name.clone());
        let keys = &app.settings.shortcuts;
        let combo = resolve_shortcut_for_target(&command.name, keys, &app.plugins.commands);
        let label = match (command.description.is_empty(), &combo) {
            (true, _) => format!("Run {}", command.name),
            (_, Some(_)) => format!("{} ({})", command.description, command.name),
            _ => command.description.clone(),
        };
        out.push(HelpMenuEntry {
            id: command.name.clone(),
            key: combo.unwrap_or_else(|| command.name.clone()),
            label,
        });
    }

    // The other commands of ours, so that every one is in the list.
    for &(command, label) in BINDABLE_SLASH_COMMANDS {
        if !covered_slashes.insert(command.to_string()) {
            continue;
        }
        let keys = &app.settings.shortcuts;
        let combo = resolve_shortcut_for_target(command, keys, &app.plugins.commands);
        out.push(HelpMenuEntry {
            id: command.to_string(),
            label: match combo {
                Some(_) => format!("{label} ({command})"),
                None => label.to_string(),
            },
            key: combo.unwrap_or_else(|| command.to_string()),
        });
    }

    // Commands of the harness that the user gave a key.
    for (target_id, combo) in &app.settings.shortcuts {
        if !target_id.starts_with('/')
            || combo.trim().is_empty()
            || covered_slashes.contains(target_id)
        {
            continue;
        }
        let bare = target_id.trim_start_matches('/');
        let desc = app
            .slash_commands
            .iter()
            .find(|c| c.name.trim_start_matches('/').eq_ignore_ascii_case(bare))
            .and_then(|c| c.description.as_deref())
            .filter(|d| !d.trim().is_empty())
            .map(|d| format!("{target_id} — {d}"))
            .unwrap_or_else(|| format!("Run {target_id}"));
        out.push(HelpMenuEntry {
            id: target_id.clone(),
            key: combo.trim().to_string(),
            label: desc,
        });
    }

    out
}

pub fn filtered_help_items_for_app(app: &AppState, query: &str) -> Vec<HelpMenuEntry> {
    let q = query.trim().to_lowercase();
    build_help_menu_entries(app)
        .into_iter()
        .filter(|e| {
            q.is_empty()
                || e.id.to_lowercase().contains(&q)
                || e.key.to_lowercase().contains(&q)
                || e.label.to_lowercase().contains(&q)
        })
        .collect()
}

pub(super) fn render_help(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let help_key =
        resolve_shortcut_for_target("help", &app.settings.shortcuts, &app.plugins.commands);
    let entries = filtered_help_items_for_app(app, &app.overlay_query);
    let is_filtering = !app.overlay_query.trim().is_empty();
    let badge_txt = if is_filtering {
        format!(
            "{} match{}",
            entries.len(),
            if entries.len() == 1 { "" } else { "es" }
        )
    } else {
        help_key.unwrap_or_else(|| "/help".to_string())
    };
    let badge_fg = if is_filtering && !entries.is_empty() {
        t.cyan
    } else {
        t.muted
    };
    let full_hint = " ↑/↓ navigate · Enter run · Esc close";
    let key_col_w_nat = entries
        .iter()
        .map(|e| e.key.width())
        .max()
        .unwrap_or(10)
        .clamp(9, 14);
    let max_row_w = entries
        .iter()
        .map(|e| 2 + key_col_w_nat + 2 + e.label.width() + 1)
        .max()
        .unwrap_or("  No matching shortcuts.".width());
    let content_w = (" Shortcuts & Menu ".width() + badge_txt.width() + 6)
        .max(full_hint.width() + 10)
        .max(max_row_w);
    let list_rows = entries.len().max(1);
    let max_h = (((full.height as u32) * 72 / 100) as u16).clamp(12, 36);
    let w = compact_modal_width(full, content_w, 44, 68);
    let h = compact_modal_height(full, 1 + 1 + list_rows + 1 + 1, 7, max_h);
    let area = centered_fixed_rect(full, w, h);

    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "Shortcuts & Menu",
            badge: Some((&badge_txt, badge_fg)),
            border_color: t.cyan,
            header_rows: 1,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );

    if let Some(hdr) = shell.header {
        render_modal_search(
            frame,
            hdr,
            &app.overlay_query,
            "Filter shortcuts or /commands…",
            t,
        );
    }

    let list_area = shell.body;
    let mut hits = Vec::new();
    let mut win_start = 0usize;
    let mut win_end = 0usize;
    let key_col_w = if list_area.width < 52 {
        key_col_w_nat.min(10)
    } else {
        key_col_w_nat
    };
    let col_gap = if list_area.width < 52 { " " } else { "  " };
    if entries.is_empty() {
        render_modal_empty(frame, list_area, "No matching shortcuts.", t);
    } else {
        let sel_idx = app.overlay_selected.min(entries.len().saturating_sub(1));
        let (start, end) = window_slice(entries.len(), sel_idx, list_area.height as usize);
        win_start = start;
        win_end = end;
        push_list_row_hits(&mut hits, list_area, start, end);
        for (offset, entry) in entries[start..end].iter().enumerate() {
            let i = start + offset;
            let row_y = list_area.y.saturating_add(offset as u16);
            let is_sel = i == sel_idx;
            let chrome = modal_row_chrome(is_sel, false, t.cyan, t);
            let key_disp = truncate_display(&entry.key, key_col_w);
            let key_pad = key_col_w.saturating_sub(key_disp.width());
            let label_avail = (list_area.width as usize)
                .saturating_sub(2 + key_col_w + col_gap.width() + 1)
                .max(4);
            let label_disp = truncate_display(&entry.label, label_avail);
            let label_style = if is_sel {
                Style::default()
                    .fg(t.fg_bright)
                    .bg(chrome.bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.fg).bg(chrome.bg)
            };
            let spans = highlight_modal_spans(
                vec![
                    chrome.rail,
                    Span::styled(
                        format!("{key_disp}{}", " ".repeat(key_pad)),
                        Style::default()
                            .fg(t.orange)
                            .bg(chrome.bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(col_gap, chrome.bg_style),
                    Span::styled(label_disp, label_style),
                ],
                1,
                &app.overlay_query,
                t,
            );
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

    if let Some(foot) = shell.footer {
        let help_hint = if foot.width < 46 {
            " ↑/↓ · Enter · Esc"
        } else {
            full_hint
        };
        render_modal_footer_hint(
            frame,
            foot,
            help_hint,
            ModalScrollPos::from_window(app.overlay_selected, entries.len(), win_start, win_end),
            t,
        );
    }
    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
