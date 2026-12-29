use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::state::app::{AppState, PaneRole, PopupItem};
use crate::ui::bar::bar_layout;
use crate::ui::bg_panels::{bg_tasks_bar_height, render_bg_task_rows};
use crate::ui::composer::{composer_height, render_composer, render_popup, render_todos};
use crate::ui::kitty_media::KittyMediaManager;
use crate::ui::modal::harness_short_label;
use crate::ui::overlays::{HitRegion, UiHit};
use crate::ui::request_card::{render_request_card, request_card_height, CardContext};
use crate::ui::text::{has_control_chars, one_line, truncate_display, wrap_styled_spans};
use crate::ui::timeline::{
    render_timeline, HitRowEntry, TimelinePlainLines, VisibleMediaKind, VisibleMediaSlot,
};

fn rects_overlap(a: Rect, b: Rect) -> bool {
    a.width > 0
        && a.height > 0
        && b.width > 0
        && b.height > 0
        && a.x < b.x.saturating_add(b.width)
        && b.x < a.x.saturating_add(a.width)
        && a.y < b.y.saturating_add(b.height)
        && b.y < a.y.saturating_add(a.height)
}

pub struct LayoutAreas {
    pub timeline: Rect,
    pub composer: Rect,
    pub composer_text_rect: Rect,
    pub status_drawer: Rect,
    pub bg_panel: Rect,
    pub bg_terminal: Rect,
    /// The card of the request that waits. Empty if there is none.
    pub request_card: Rect,
    pub scroll_y: usize,
    pub prompt_indices: Vec<usize>,
    pub total_lines: usize,
    pub hit_rows: Vec<HitRowEntry>,
    pub visible_media: Vec<VisibleMediaSlot>,
    pub timeline_plain_lines: TimelinePlainLines,
    pub ui_hits: Vec<HitRegion>,
    pub overlay_rect: Option<Rect>,
    pub popup_rect: Option<Rect>,
}

const MIN_TIMELINE_ROWS: u16 = 3;

/// Keeps since when the request on screen is there. A click right after that was not meant for it.
fn note_shown_request(app: &mut AppState) {
    let key = app.pending_requests.first().map(|r| r.card_key());
    if key.as_ref() != app.request_shown.as_ref().map(|(key, _)| key) {
        app.request_shown = key.map(|key| (key, std::time::Instant::now()));
    }
}

fn card_context(app: &AppState) -> CardContext {
    let Some(request) = app.pending_requests.first() else {
        return CardContext::default();
    };
    let origin = request.asked_by.as_ref();
    let worker = origin.and_then(|by| app.team.by_session(&by.session_id));
    let session = worker.map_or(app, |worker| &worker.app);
    let harness = match session.display_name.is_empty() {
        true => &session.osc_app,
        false => &session.display_name,
    };
    let model = session.effective_model_name();
    let asker = if model.is_empty() {
        format!("{harness} · {}", session.title)
    } else {
        format!("{harness} · {model} · {}", session.title)
    };
    CardContext {
        asker,
        others: app.pending_requests.len() - 1,
    }
}

pub fn render_app(
    frame: &mut Frame,
    app: &mut AppState,
    kitty: &mut KittyMediaManager,
) -> LayoutAreas {
    if app.role != PaneRole::Main {
        let areas = crate::ui::viewer::render_viewer(frame, app, kitty);
        hide_control_chars(frame);
        return areas;
    }
    let full = frame.area();
    let shelf_h = crate::ui::attachments::attachment_shelf_height(app, full.height);
    let bg_tasks_h = bg_tasks_bar_height(app, full.width, full.height);
    let comp_h = composer_height(app, full.width, full.height);
    let bar = bar_layout(app, full.width, kitty.enabled);
    let max_footer_h = (full.height / 4).clamp(1, 5);
    let footer_h = (bar.lines.len() as u16).clamp(1, max_footer_h);
    note_shown_request(app);
    let card = card_context(app);
    let request = app.pending_requests.first();
    let pending_h = match request {
        Some(req) => {
            let others = MIN_TIMELINE_ROWS + shelf_h + bg_tasks_h + comp_h + footer_h;
            let free = full.height.saturating_sub(others);
            request_card_height(req, &card, full.width, free, &app.theme)
        }
        None => crate::ui::composer::todos_height(app, full.height),
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(MIN_TIMELINE_ROWS),
            Constraint::Length(pending_h),
            Constraint::Length(shelf_h),
            Constraint::Length(bg_tasks_h),
            Constraint::Length(comp_h),
            Constraint::Length(footer_h),
        ])
        .split(full);

    let mut ui_hits = Vec::new();
    let (
        prompt_indices,
        scroll_y,
        total_lines,
        hit_rows,
        mut visible_media,
        timeline_plain_lines,
        sticky_hits,
    ) = render_timeline(frame, chunks[0], app, kitty);
    ui_hits.extend(sticky_hits);
    let mut request_card = Rect::default();
    match app.pending_requests.first() {
        Some(req) => {
            request_card = chunks[1];
            let hits = render_request_card(frame, request_card, req, &card, &app.theme);
            ui_hits.extend(hits.into_iter().map(|(area, hit)| HitRegion {
                area,
                hit: UiHit::Request(hit),
            }));
        }
        None => ui_hits.extend(render_todos(frame, chunks[1], app)),
    }
    let (shelf_hits, shelf_media) =
        crate::ui::attachments::render_attachment_shelf(frame, chunks[2], app, kitty);
    ui_hits.extend(shelf_hits);
    visible_media.extend(shelf_media);
    let (bg_task_hits, bg_terminal) = render_bg_task_rows(frame, chunks[3], app);
    ui_hits.extend(bg_task_hits);
    let selected_chars = if let Some(txt) = app.selected_composer_text() {
        txt.chars().count()
    } else if let Some(sel) = app.timeline_selection_range() {
        timeline_plain_lines.extract_selection(sel).chars().count()
    } else {
        0
    };
    let (composer_hits, composer_text_rect, status_drawer) =
        render_composer(frame, chunks[4], app, selected_chars);
    ui_hits.extend(composer_hits);
    frame.render_widget(Paragraph::new(bar.lines), chunks[5]);
    let footer_right = chunks[5].x.saturating_add(chunks[5].width);
    for (row_idx, col_start, w, hit) in bar.hits {
        if (row_idx as u16) < chunks[5].height && col_start < chunks[5].width {
            let x = chunks[5].x.saturating_add(col_start);
            let clamped_w = w.min(footer_right.saturating_sub(x));
            if clamped_w > 0 {
                ui_hits.push(HitRegion {
                    area: Rect {
                        x,
                        y: chunks[5].y.saturating_add(row_idx as u16),
                        width: clamped_w,
                        height: 1,
                    },
                    hit,
                });
            }
        }
    }

    let popup_anchor = if shelf_h > 0 {
        chunks[2]
    } else if bg_tasks_h > 0 {
        chunks[3]
    } else {
        chunks[4]
    };
    let mut popup_rect = None;
    let harness = harness_short_label(&app.driver);
    let for_harness = app
        .current_slash_query()
        .is_some_and(|q| q.starts_with('/'));
    if for_harness && app.harness_commands().next().is_none() {
        // Some harnesses say what they know only once they run, and some know only what we do.
        let note = PopupItem {
            label: format!("{harness} lists no commands of its own so far"),
            value: String::new(),
            description: Some("//name still reaches it as /name".into()),
            badge: None,
        };
        let title = format!("{harness} commands");
        if let Some((area, _)) =
            render_popup(frame, popup_anchor, &[note], usize::MAX, &title, &app.theme)
        {
            popup_rect = Some(area);
        }
    } else if !app.slash_popup.is_empty() {
        let title = if for_harness {
            format!("{harness} commands")
        } else {
            "Commands & Skills".into()
        };
        if let Some((area, phits)) = render_popup(
            frame,
            popup_anchor,
            &app.slash_popup,
            app.popup_selected,
            &title,
            &app.theme,
        ) {
            popup_rect = Some(area);
            ui_hits.extend(phits);
        }
    } else if !app.at_popup.is_empty() {
        if let Some((area, phits)) = render_popup(
            frame,
            popup_anchor,
            &app.at_popup,
            app.popup_selected,
            "Files",
            &app.theme,
        ) {
            popup_rect = Some(area);
            ui_hits.extend(phits);
        }
    }

    // If a `/` or `@` autocomplete popup is open above the composer, crop or hide only the
    // background media slots that actually intersect `popup_rect` so images higher up stay visible.
    if let Some(pr) = popup_rect {
        let min_vis = crate::state::settings::clamp_media_min_visible_rows(
            app.settings.media_min_visible_rows,
        );
        visible_media.retain_mut(|slot| {
            if slot.allow_when_overlay {
                return true;
            }
            let slot_cols = slot.cols.max(2);
            let slot_rect = Rect {
                x: slot.screen_col,
                y: slot.screen_row,
                width: slot_cols,
                height: slot.rows,
            };
            if !rects_overlap(pr, slot_rect) {
                return true;
            }
            // If the popup overlaps the bottom of a timeline image, crop above `pr.y`.
            if slot.screen_row < pr.y {
                let keep_rows = pr.y - slot.screen_row;
                if keep_rows >= min_vis.min(slot.total_rows.max(1)) {
                    slot.rows = keep_rows;
                    return true;
                }
            }
            false
        });
    }

    let mut overlay_rect = None;
    if !matches!(app.overlay, crate::state::app::Overlay::None) {
        let kitty_enabled = kitty.enabled;
        let ol = crate::ui::overlays::render_overlay_with_media(
            frame,
            full,
            app,
            Some(kitty),
            kitty_enabled,
        );
        app.end_doc_scroll();
        overlay_rect = Some(ol.modal);
        ui_hits.extend(ol.hits);
        visible_media.extend(ol.media);
    }

    for (row_idx, col_start, reserved_cols, key, png) in bar.icons {
        if (row_idx as u16) < chunks[5].height && col_start < chunks[5].width {
            let icon_rect = Rect {
                x: chunks[5].x.saturating_add(col_start),
                y: chunks[5].y.saturating_add(row_idx as u16),
                width: reserved_cols.min(chunks[5].width.saturating_sub(col_start)),
                height: 1,
            };
            let covered = overlay_rect.is_some_and(|r| rects_overlap(r, icon_rect))
                || popup_rect.is_some_and(|r| rects_overlap(r, icon_rect));
            if !covered || overlay_rect.is_some() {
                visible_media.push(VisibleMediaSlot {
                    screen_row: icon_rect.y,
                    screen_col: icon_rect.x,
                    cols: icon_rect.width.max(1),
                    rows: 1,
                    total_cols: icon_rect.width.max(1),
                    total_rows: 1,
                    crop_top_rows: 0,
                    kind: VisibleMediaKind::InlinePng {
                        key,
                        png,
                        centered_2row: false,
                    },
                    allow_when_overlay: !covered,
                    redraw_tag: app.theme.cache_key(),
                });
            }
        }
    }

    if let Some(toast) = render_toast(frame, chunks[0], overlay_rect.or(popup_rect), app) {
        ui_hits.push(HitRegion {
            area: toast,
            hit: UiHit::DismissToast,
        });
        // Kitty paints over text. Keep the part of a timeline image below the notice.
        let min_rows = crate::state::settings::clamp_media_min_visible_rows(
            app.settings.media_min_visible_rows,
        );
        visible_media.retain_mut(|slot| {
            let rect = Rect::new(slot.screen_col, slot.screen_row, slot.cols, slot.rows);
            if !rects_overlap(rect, toast) {
                return true;
            }
            let crop = toast.bottom().saturating_sub(rect.y);
            slot.screen_row += crop;
            slot.crop_top_rows = slot.crop_top_rows.saturating_add(crop);
            slot.rows = slot.rows.saturating_sub(crop);
            slot.rows >= min_rows.min(slot.total_rows.max(1))
        });
    }

    fill_background(frame, app.theme.bg);
    hide_control_chars(frame);

    LayoutAreas {
        timeline: chunks[0],
        composer: chunks[4],
        composer_text_rect,
        status_drawer,
        request_card,
        bg_panel: chunks[3],
        bg_terminal,
        scroll_y,
        prompt_indices,
        total_lines,
        hit_rows,
        visible_media,
        timeline_plain_lines,
        ui_hits,
        overlay_rect,
        popup_rect,
    }
}

/// Float above the timeline, leaving the right-hand scroll rail and the footer in place.
fn render_toast(
    frame: &mut Frame,
    timeline: Rect,
    overlay: Option<Rect>,
    app: &AppState,
) -> Option<Rect> {
    let message = one_line(app.active_toast()?);
    if timeline.height == 0 || timeline.width < 6 || message.trim().is_empty() {
        return None;
    }
    let t = &app.theme;
    let limit = overlay
        .map_or(timeline.height, |r| r.y.saturating_sub(timeline.y).max(1))
        .min(timeline.height)
        .min(3);
    let wrap_w = (timeline.width - 5) as usize;
    let wrapped = wrap_styled_spans(vec![Span::raw(message)], wrap_w);
    let clipped = wrapped.len() > limit as usize;
    let lines: Vec<_> = wrapped
        .into_iter()
        .take(limit as usize)
        .enumerate()
        .map(|(i, mut spans)| {
            if clipped && i + 1 == limit as usize {
                let text = Line::from(spans).to_string();
                spans = vec![Span::raw(truncate_display(&format!("{text}…"), wrap_w))];
            }
            spans.insert(0, Span::raw(if i == 0 { " ● " } else { "   " }));
            Line::from(spans)
        })
        .collect();
    let width = lines.iter().map(Line::width).max()?.min(wrap_w + 3) as u16 + 1;
    let rect = Rect::new(
        timeline.right() - 1 - width,
        timeline.y,
        width,
        lines.len() as u16,
    );
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().fg(t.yellow).bg(t.surface_alt)),
        rect,
    );
    Some(rect)
}

/// Puts the background of the user's theme where nothing else has one. The terminal shows through if
/// there is none.
fn fill_background(frame: &mut Frame, bg: Color) {
    if bg == Color::Reset {
        return;
    }
    for cell in &mut frame.buffer_mut().content {
        if cell.bg == Color::Reset {
            cell.bg = bg;
        }
    }
}

/// Text from a model, a file name or a server may hold escape sequences. Most is cleaned where it
/// comes in; this makes sure that none is ever sent to the terminal.
fn hide_control_chars(frame: &mut Frame) {
    for cell in &mut frame.buffer_mut().content {
        if has_control_chars(cell.symbol()) {
            cell.set_symbol(" ");
        }
    }
}

pub fn harness_icon(osc_app: &str) -> &'static str {
    match osc_app {
        "antigravity" | "agy" => "✦",
        "claude" | "claudeAgent" => "✳",
        "codex" => "◈",
        "cursor" => "◩",
        "pi" => "π",
        "opencode" => "⬡",
        "kiro" => "◇",
        "muse" => "♪",
        "fx" => "ƒ",
        _ => "◎",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app::{
        ActivityState, BgTaskOutputBuffer, Overlay, PendingRequest, TodoItem, ToolItemState,
        TurnState,
    };
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn narrow_toasts_wrap_above_the_timeline() {
        let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
        app.set_toast("err\n\x1b[31mone two three four five six seven");
        let mut terminal = Terminal::new(TestBackend::new(14, 5)).unwrap();
        terminal
            .draw(|f| {
                let toast = render_toast(f, f.area(), None, &app).unwrap();
                assert_eq!(toast.right(), 13);
                assert_eq!(toast.height, 3);
            })
            .unwrap();
        let screen = terminal.backend().to_string();
        assert!(screen.contains("err one") && screen.contains('…'));
        assert!(!screen.contains('\x1b'));
    }

    const HOSTILE: &str = "a\x1b]52;c;cHduZWQ=\x07b\x1b[2Jc\u{9b}31md\u{9d}0;x\u{9c}\x08\x7fe";

    #[test]
    fn nothing_on_screen_is_an_escape_sequence() {
        let mut app = AppState::new(HOSTILE.into(), "codex".into(), "codex".into());
        app.title = HOSTILE.into();
        app.model = HOSTILE.into();
        app.composer_text = HOSTILE.into();
        app.is_running = true;
        app.status_bar_expanded = true;
        app.set_toast(HOSTILE);
        let mut turn = TurnState::new("1".into(), HOSTILE.into());
        turn.set_assistant_final(
            "a",
            &format!("{HOSTILE}\n```sh\n{HOSTILE}\n```\n[{HOSTILE}](x)"),
        );
        turn.error = Some(HOSTILE.into());
        turn.tools.push(ToolItemState {
            id: "t".into(),
            item_type: "command_execution".into(),
            status: "running".into(),
            label: HOSTILE.into(),
            live_output: HOSTILE.into(),
            ..Default::default()
        });
        app.turns.push(turn);
        app.todos.push(TodoItem {
            text: HOSTILE.into(),
            status: "running".into(),
        });
        let request = PendingRequest {
            id: "r".into(),
            kind: HOSTILE.into(),
            title: HOSTILE.into(),
            prompt: HOSTILE.into(),
            options: vec![crate::state::requests::RequestOption::new(
                "accept", HOSTILE,
            )],
            ..Default::default()
        };
        for (requests, overlay) in [
            (vec![], Overlay::None),
            (vec![request], Overlay::None),
            (vec![], Overlay::TurnJump),
            (vec![], Overlay::Status),
            (vec![], Overlay::DocDiff),
        ] {
            app.pending_requests = requests;
            app.overlay = overlay;
            app.doc_title = HOSTILE.into();
            app.doc_content = HOSTILE.into();
            for (width, height) in [(160, 50), (40, 24)] {
                let mut kitty = KittyMediaManager::new(false);
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                terminal
                    .draw(|f| {
                        render_app(f, &mut app, &mut kitty);
                    })
                    .unwrap();
                let buffer = terminal.backend().buffer();
                let bad = buffer
                    .content
                    .iter()
                    .find(|c| has_control_chars(c.symbol()));
                assert!(bad.is_none(), "{:?}: {bad:?}", app.overlay);
            }
        }
    }

    fn screen_of(app: &mut AppState, width: u16, height: u16) -> String {
        let mut kitty = KittyMediaManager::new(false);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let draw = terminal.draw(|f| drop(render_app(f, app, &mut kitty)));
        draw.unwrap();
        terminal.backend().to_string()
    }

    fn app_with_command(output: &str) -> AppState {
        let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
        let mut turn = TurnState::new("1".into(), "go".into());
        turn.tools.push(ToolItemState {
            id: "t".into(),
            item_type: "command_execution".into(),
            action_kind: "command".into(),
            status: "running".into(),
            label: "run".into(),
            command: Some("cd /srv\nmake".into()),
            live_output: output.into(),
            ..Default::default()
        });
        turn.record_tool_in_timeline("t", Some(1));
        app.turns.push(turn);
        app
    }

    #[test]
    fn lines_do_not_run_together() {
        let mut app = app_with_command("");
        app.turns[0].error = Some("first line\nsecond line".into());
        app.todos.push(TodoItem {
            text: "one\ntwo".into(),
            status: "running".into(),
        });
        let screen = screen_of(&mut app, 100, 40);
        for text in ["cd /srv ↵ make", "first line  ", "  second line", "one two"] {
            assert!(screen.contains(text), "{text}:\n{screen}");
        }
    }

    #[test]
    fn open_output_stays_in_place_while_it_grows() {
        let numbered = |n: usize| (0..n).map(|i| format!("row-{i:02}\n")).collect::<String>();
        // The timeline shows the end of it as well, but without the rail.
        let rows = |screen: &str| -> Vec<String> {
            let rows = screen
                .lines()
                .filter(|l| l.contains('▎') && l.contains("row-"));
            rows.map(str::to_string).collect()
        };
        let has_end = |rows: &[String]| rows.iter().any(|row| row.contains("row-39"));

        let mut app = app_with_command(&numbered(40));
        app.global_collapsed = true;
        app.is_running = true;
        app.activity = ActivityState::Running;
        app.status_bar_expanded = true;
        screen_of(&mut app, 100, 40);
        app.status_drawer_follow_tail = false;
        app.status_drawer_scroll = 8;
        let read = rows(&screen_of(&mut app, 100, 40));
        assert!(!read.is_empty() && !has_end(&read));
        app.turns[0].tools[0].live_output = numbered(45);
        assert_eq!(rows(&screen_of(&mut app, 100, 40)), read);
        app.turns[0].tools[0].live_output.push_str("10%\r20%\n");
        app.status_drawer_follow_tail = true;
        let screen = screen_of(&mut app, 100, 40);
        assert!(screen.contains(" 20%") && !screen.contains("10%"));

        let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
        let task = serde_json::json!({
            "taskId": "bg", "itemId": "i", "kind": "command", "command": "x", "label": "x",
        });
        app.background_tasks = vec![serde_json::from_value(task).unwrap()];
        let output = |n| BgTaskOutputBuffer {
            output: numbered(n),
            running: true,
            truncated: false,
        };
        app.bg_task_outputs.insert("i".into(), output(40));
        app.open_bg_terminal("bg".into());
        screen_of(&mut app, 100, 40);
        app.bg_terminal_follow_tail = false;
        app.bg_terminal_scroll = 8;
        let read = rows(&screen_of(&mut app, 100, 40));
        assert!(!read.is_empty() && !has_end(&read));
        app.bg_task_outputs.insert("i".into(), output(45));
        assert_eq!(rows(&screen_of(&mut app, 100, 40)), read);
    }

    #[test]
    fn a_long_search_shows_what_is_typed() {
        let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
        app.overlay = Overlay::Help;
        app.overlay_query = format!("{}-the-end", "x".repeat(200));
        for (width, height) in [(160, 50), (40, 24)] {
            assert!(screen_of(&mut app, width, height).contains("-the-end▏"));
        }
    }
}
