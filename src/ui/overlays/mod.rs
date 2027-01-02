use crate::bridge::protocol::ModelInfo;
use crate::state::app::{
    is_orchestrator_slug, is_placeholder_model, AppState, DocViewerMode, MessageRole, Overlay,
    PickerTab, SessionState, SettingsTab, SkillConfirmKind, SkillScopeTab, SkillSortMode, TeamRole,
};
use crate::state::history::SessionIndexEntry;
use crate::state::plugins::CardInput;
use crate::state::settings::{
    clamp_bg_terminal_max_lines, clamp_collapse_paste_lines, clamp_collapsed_prompt_lines,
    clamp_double_esc_force_ms, clamp_max_cached_images, clamp_media_max_edge_px,
    clamp_media_max_png_kb, clamp_media_min_visible_rows, clamp_media_resync_delay_ms,
    clamp_mouse_scroll_lines, clamp_quick_return_secs, clamp_resume_window_turns,
    clamp_toast_duration_secs, clamp_video_max_frame_kb, clamp_video_preview_fps,
    clamp_visible_work_items, TeamExecutor, TeamKnob,
};
use crate::ui::attachments::{format_bytes, is_effective_remote_session};
use crate::ui::keybindings::{
    is_shortcut_customized, lookup_builtin_shortcut, resolve_shortcut_for_target, BUILTIN_SHORTCUTS,
};
use crate::ui::kitty_media::{
    fit_modal_media_cells, DirectMediaStatus, KittyMediaManager, MermaidRenderStatus,
};
use crate::ui::markdown::{
    highlight_code_lines_with_theme, parse_mermaid_marker, prefix_rich_line,
    render_diff_line_with_theme, render_markdown_for_timeline_rich, wrap_rich_line, RichLine,
};
use crate::ui::mermaid::style_mermaid_lines;
use crate::ui::modal::{
    centered_fixed_rect, checkbox, compact_modal_height, compact_modal_width, format_relative_age,
    harness_accent_color, harness_icon_slot_width, harness_short_label, highlight_modal_spans,
    modal_row_chrome, render_harness_icon_span, render_modal_divider, render_modal_empty,
    render_modal_footer_hint, render_modal_footer_spans, render_modal_search, render_modal_shell,
    render_modal_shell_with_bg, render_padded_row, HarnessIconMode, ModalScrollPos, ModalShell,
    ModalShellSpec,
};
use crate::ui::request_card::RequestHit;
pub use crate::ui::text::one_line;
use crate::ui::text::{end_that_fits, sanitize_terminal_text, truncate_display, wrap_styled_spans};
use crate::ui::theme::Theme;
use crate::ui::timeline::{MediaControlAction, VisibleMediaKind, VisibleMediaSlot};
use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};
use unicode_width::UnicodeWidthStr;

mod context;
mod doc;
mod fmt;
mod harness;
mod help;
mod mcp;
mod mode;
mod model_picker;
mod picker;
mod plugin;
mod resume;
mod rollback;
mod rules;
mod settings;
mod settings_look;
mod skills;
mod status;
mod team_picker;
mod thread_nav;

use context::*;
use doc::*;
pub use fmt::*;
pub use harness::*;
pub use help::*;
pub use mcp::*;
pub use mode::*;
pub use model_picker::*;
use picker::*;
use plugin::*;
pub use resume::*;
use rollback::*;
pub use rules::*;
pub use settings::*;
pub use settings_look::*;
pub use skills::*;
use status::*;
pub use team_picker::*;
pub use thread_nav::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiHit {
    DismissToast,
    OpenHarness,
    OpenModel,
    CycleEffort,
    ToggleFast,
    OpenContext,
    /// A shortcut target or a `/command`.
    Run(String),
    /// An item of the bar that its plugin has a function for.
    PluginItem(String),
    PluginCard(CardInput),
    PopupItem(usize),
    OverlayItem(usize),
    OverlayToggleHandoff,
    OverlayCycleEffort,
    OverlayCycleSpeed,
    OverlayApplyModel,
    OverlaySetDefaultModel,
    OverlayPickerTab(PickerTab),
    /// The value of a row on the Team tab.
    OverlayCycleTeamRow(usize),
    OverlayApplyPicker,
    OverlayToggleMcpDeferred(usize),
    OverlayToggleRule(usize),
    OverlayRefreshStatus,
    OverlayCopyStatus,
    OverlayCompactContext,
    OverlayToggleBgCompaction,
    OverlayCompactThresholdStep(i8),
    OverlayCompactThresholdSet(Option<u8>),
    OverlaySettingsTab(SettingsTab),
    OverlayResetShortcuts,
    /// Does what the key does.
    OverlayKey(KeyCode, KeyModifiers),
    OverlaySkillScopeTab(SkillScopeTab),
    OverlaySkillFilter,
    OverlaySkillSort,
    OverlaySkillToggleHidden,
    OverlaySkillToggleEnabled,
    OverlaySkillDelete,
    OverlaySkillDedup,
    OverlaySkillDedupAll,
    OverlaySkillUpdate,
    OverlaySkillCheckUpdates,
    OverlaySkillConfirmOk,
    OverlaySkillConfirmCancel,
    OverlaySkillConfirmToggleTarget,
    OverlayCopyDoc,
    OverlayClose,
    OverlayOpenDocExternal,
    OverlayCopyDocScp,
    OverlayShareMedia,
    OverlayToggleHtmlSource,
    OverlayOpenDocLink(String),
    OverlayDocScroll(i16),
    OverlayDocMediaControl {
        slot_id: u32,
        action: MediaControlAction,
    },
    ExpandPastedBlock(u32),
    RemoveAttachment(String),
    OpenAttachment(String),
    CopySelection,
    ClearSelection,
    SteerQueued,
    EditQueued,
    ToggleTodos,
    ToggleBgPanel,
    ToggleStatusDrawer,
    OpenBackgroundTask(String),
    KillBackgroundTask(String),
    OpenSubagent(String),
    KillSubagent(String),
    CloseBgTerminal,
    ScrollBgTerminalTail,
    JumpToTurn(usize),
    /// Back from an executor to the main session.
    LeaveView,
    /// The Team tab with the executor selected.
    OpenTeam,
    OpenMode,
    /// Something on the card of the request that waits.
    Request(RequestHit),
}

#[derive(Debug, Clone)]
pub struct HitRegion {
    pub area: Rect,
    pub hit: UiHit,
}

impl HitRegion {
    pub fn contains(&self, col: u16, row: u16) -> bool {
        col >= self.area.x
            && col < self.area.x.saturating_add(self.area.width)
            && row >= self.area.y
            && row < self.area.y.saturating_add(self.area.height)
    }
}

#[derive(Debug, Clone, Default)]
pub struct OverlayLayout {
    pub modal: Rect,
    pub hits: Vec<HitRegion>,
    pub media: Vec<VisibleMediaSlot>,
}

pub fn window_slice(len: usize, selected: usize, height: usize) -> (usize, usize) {
    if len == 0 || height == 0 {
        return (0, 0);
    }
    let h = height.min(len);
    let sel = selected.min(len - 1);
    let start = if sel < h { 0 } else { sel + 1 - h };
    (start, (start + h).min(len))
}

fn line_display_width(line: &Line<'_>) -> usize {
    line.spans.iter().map(|s| s.content.width()).sum()
}

fn wrapped_line_rows(text: &str, width: usize) -> usize {
    if width == 0 {
        return 1;
    }
    if text.width() <= width {
        return 1;
    }
    let mut rows = 1usize;
    let mut cur = 0usize;
    for part in text.split_inclusive(' ') {
        let word = part.trim_end_matches(' ');
        let word_w = word.width();
        let part_w = part.width();
        if cur > 0 && cur + word_w > width {
            rows += 1;
            cur = 0;
        }
        if word_w > width {
            let rem = cur + word_w;
            rows += (rem - 1) / width;
            cur = ((rem - 1) % width) + 1;
            let spaces = part_w - word_w;
            cur = (cur + spaces).min(width);
        } else {
            cur += part_w;
            if cur > width {
                cur = width;
            }
        }
    }
    rows
}

fn wrapped_lines_height(lines: &[Line<'_>], width: usize) -> usize {
    if width == 0 {
        return lines.len().max(1);
    }
    lines
        .iter()
        .map(|line| {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            wrapped_line_rows(&text, width)
        })
        .sum::<usize>()
        .max(1)
}

/// Wrapped text that scrolls if it does not fit. Returns what to show in the footer then.
fn render_card_body(
    frame: &mut Frame,
    body: Rect,
    lines: Vec<Line<'static>>,
    app: &AppState,
) -> Option<ModalScrollPos> {
    let width = body.width.max(1) as usize;
    let wrapped: Vec<Line<'static>> = lines
        .into_iter()
        .flat_map(|line| {
            if line.spans.is_empty() {
                vec![Line::from("")]
            } else {
                wrap_styled_spans(line.spans, width)
                    .into_iter()
                    .map(Line::from)
                    .collect()
            }
        })
        .collect();
    let rows = wrapped.len();
    let max_scroll = rows
        .saturating_sub(body.height as usize)
        .min(u16::MAX as usize) as u16;
    app.card_max_scroll.set(max_scroll);
    let scroll = app.card_scroll.min(max_scroll);
    let start = scroll as usize;
    let visible: Vec<Line<'static>> = wrapped
        .into_iter()
        .skip(start)
        .take(body.height as usize)
        .collect();
    frame.render_widget(Paragraph::new(visible), body);
    (max_scroll > 0).then_some(ModalScrollPos {
        selected_1b: start + 1,
        total: rows,
        has_up: scroll > 0,
        has_down: scroll < max_scroll,
    })
}

#[cfg(test)]
pub fn render_overlay(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    render_overlay_with_media(frame, full, app, None, false)
}

#[cfg(test)]
pub fn render_overlay_with_kitty(
    frame: &mut Frame,
    full: Rect,
    app: &AppState,
    kitty_enabled: bool,
) -> OverlayLayout {
    render_overlay_with_media(frame, full, app, None, kitty_enabled)
}

pub fn render_overlay_with_media(
    frame: &mut Frame,
    full: Rect,
    app: &AppState,
    kitty: Option<&mut KittyMediaManager>,
    kitty_enabled: bool,
) -> OverlayLayout {
    // Only a frame would fit, and there is nothing in the buffer where its content would go.
    if full.width < 3 || full.height < 3 {
        return OverlayLayout::default();
    }
    match app.overlay {
        Overlay::None => OverlayLayout::default(),
        Overlay::Picker(PickerTab::Harness) => {
            render_harness_switcher(frame, full, app, kitty_enabled)
        }
        Overlay::Picker(PickerTab::Model) => render_model_picker(frame, full, app),
        Overlay::Picker(PickerTab::Team) => render_team_picker(frame, full, app, kitty_enabled),
        Overlay::Plugin => render_plugin_card(frame, full, app),
        Overlay::Status => render_status(frame, full, app),
        Overlay::Context => render_context(frame, full, app),
        Overlay::Resume => render_resume(frame, full, app, kitty_enabled),
        Overlay::Help => render_help(frame, full, app),
        Overlay::DocDiff => render_doc_diff(frame, full, app, kitty, kitty_enabled),
        Overlay::Find => render_find_bar(frame, full, app),
        Overlay::TurnJump => render_turn_jump(frame, full, app),
        Overlay::Mcp => render_mcp(frame, full, app),
        Overlay::Skills => render_skills(frame, full, app),
        Overlay::Rules => render_rules(frame, full, app),
        Overlay::Settings => render_settings(frame, full, app),
        Overlay::MessageActions => render_message_actions(frame, full, app),
        Overlay::RollbackConfirm => render_rollback_confirm(frame, full, app),
        Overlay::Mode => render_mode_picker(frame, full, app),
    }
}

fn push_clamped_hit(hits: &mut Vec<HitRegion>, container: Rect, area: Rect, hit: UiHit) {
    let x = area.x.max(container.x);
    let y = area.y.max(container.y);
    let right = area
        .x
        .saturating_add(area.width)
        .min(container.x.saturating_add(container.width));
    let bottom = area
        .y
        .saturating_add(area.height)
        .min(container.y.saturating_add(container.height));
    if x < right && y < bottom {
        hits.push(HitRegion {
            area: Rect {
                x,
                y,
                width: right - x,
                height: bottom - y,
            },
            hit,
        });
    }
}

fn push_list_row_hits(hits: &mut Vec<HitRegion>, list_area: Rect, start: usize, end: usize) {
    for (offset, i) in (start..end).enumerate() {
        let y = list_area.y.saturating_add(offset as u16);
        push_clamped_hit(
            hits,
            list_area,
            Rect {
                x: list_area.x,
                y,
                width: list_area.width,
                height: 1,
            },
            UiHit::OverlayItem(i),
        );
    }
}

#[cfg(test)]
mod tests;
