use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::state::app::{
    ActivityState, AppState, Attachment, AttachmentKind, MessageRole, Overlay, TimelineAnchor,
    ToolItemState, TurnState, WorkSegment, WorkTimelineEntry,
};
use crate::ui::attachments::{
    file_badge_tag_and_color, format_bytes, percent_decode_uri_path, resolve_link_path,
};
use crate::ui::composer::activity_color;
use crate::ui::kitty_media::{
    fit_image_cells, DirectMediaStatus, KittyMediaManager, MermaidRenderStatus,
};
use crate::ui::markdown::{
    highlight_code_lines_with_theme, parse_markdown_image, parse_mermaid_marker, parse_syw_marker,
    prefix_rich_line, render_diff_line_in, render_markdown_for_timeline_rich,
    render_markdown_with_theme_rich, render_plain_with_links, wrap_rich_line, RichLine, SywMarker,
};
use crate::ui::mermaid::{style_mermaid_lines, MermaidDiagram};
use crate::ui::overlays::{HitRegion, UiHit};
use crate::ui::text::{
    apply_col_highlights_to_spans, char_columns, command_row, find_query_col_ranges, one_line,
    path_in, path_tail, plain_tool_label, sanitize_terminal_output, sanitize_terminal_text,
    truncate_display, wrap_hanging,
};
use crate::ui::theme::Theme;

type MarkdownKey = (String, u64, u16, u64);

// Only the thread that draws uses these.
thread_local! {
    static TURN_MD_CACHE: RefCell<HashMap<MarkdownKey, Arc<Vec<RichLine>>>> = RefCell::default();
    static STREAMING_MD_CACHE: RefCell<Option<(MarkdownKey, Arc<Vec<RichLine>>)>> =
        RefCell::default();
    /// By turn, with the fingerprint of what it was drawn from.
    static TURN_RENDER_CACHE: RefCell<HashMap<String, (u64, Arc<CachedTurnRender>)>> =
        RefCell::default();
}
const MAX_TURN_MD_CACHE: usize = 256;
const MIN_TURN_RENDER_CACHE: usize = 64;

struct CachedTurnRender {
    lines: Vec<Line<'static>>,
    prompt_lines_count: usize,
    hit_rows: Vec<HitRowEntry>,
    media_anchors: Vec<LogicalMediaAnchor>,
}

/// Viewport-scoped plain text view of timeline lines (visible + margin + active selection),
/// exposing document-level row indices without allocating plain text for off-screen turns.
#[derive(Debug, Clone, Default)]
pub struct TimelinePlainLines {
    total_lines: usize,
    start_row: usize,
    lines: Vec<String>,
}

impl TimelinePlainLines {
    pub fn len(&self) -> usize {
        self.total_lines
    }

    pub fn get(&self, doc_line: usize) -> Option<&str> {
        let rel = doc_line.checked_sub(self.start_row)?;
        self.lines.get(rel).map(String::as_str)
    }

    pub fn extract_selection(&self, sel: ((usize, usize), (usize, usize))) -> String {
        if self.total_lines == 0 {
            return String::new();
        }
        let ((r0, c0), (r1, c1)) = if sel.0 <= sel.1 { sel } else { (sel.1, sel.0) };
        if (r0, c0) == (r1, c1) || r0 >= self.total_lines {
            return String::new();
        }
        let last_r = r1.min(self.total_lines - 1);
        let mut out = Vec::with_capacity(last_r - r0 + 1);
        for r in r0..=last_r {
            let sc = if r == r0 { c0 } else { 0 };
            let ec = if r == r1 { c1 } else { usize::MAX };
            let text = self.get(r).unwrap_or("");
            out.push(slice_display_cols(text, sc, ec));
        }
        out.join("\n")
    }
}

pub fn clear_turn_render_cache() {
    TURN_RENDER_CACHE.with_borrow_mut(HashMap::clear);
}

fn turn_render_fingerprint(
    t_idx: usize,
    turn: &TurnState,
    app: &AppState,
    focused: bool,
    width: u16,
    kitty: &KittyMediaManager,
    has_media: bool,
) -> u64 {
    let mut h = DefaultHasher::new();
    t_idx.hash(&mut h);
    width.hash(&mut h);
    app.cwd.hash(&mut h);
    app.theme.cache_key().hash(&mut h);
    app.settings.compact_thoughts.hash(&mut h);
    app.settings.visible_work_items.hash(&mut h);
    app.settings.collapsed_prompt_lines.hash(&mut h);
    app.global_collapsed.hash(&mut h);
    focused.hash(&mut h);
    kitty.enabled.hash(&mut h);
    if has_media {
        app.timeline_viewport_height.max(24).hash(&mut h);
        kitty.media_render_fingerprint().hash(&mut h);
    }
    turn.hash(&mut h);
    for tool in &turn.tools {
        app.expanded_tools.contains(&tool.id).hash(&mut h);
    }
    h.finish()
}

/// Whether `TURN_RENDER_CACHE` keeps the turn once it is drawn.
fn is_turn_kept(t_idx: usize, turn: &TurnState, app: &AppState) -> bool {
    let is_last = t_idx + 1 == app.turns.len();
    let has_notes = app.pending_recovery.is_some()
        || turn.error.is_some()
        || matches!(turn.status.as_str(), "failed" | "interrupted");
    turn.completed && !(is_last && has_notes)
}

fn render_turn_cached(
    t_idx: usize,
    turn: &TurnState,
    app: &AppState,
    focused: bool,
    width: u16,
    kitty: &mut KittyMediaManager,
) -> Arc<CachedTurnRender> {
    let is_kept = is_turn_kept(t_idx, turn, app);
    let has_media = is_kept && turn.has_potential_media();
    let fingerprint = |kitty: &KittyMediaManager, has_media| {
        turn_render_fingerprint(t_idx, turn, app, focused, width, kitty, has_media)
    };
    let key = is_kept.then(|| fingerprint(kitty, has_media));
    let cached = key.and_then(|key| {
        TURN_RENDER_CACHE.with_borrow(|map| {
            let (drawn_from, block) = map.get(&turn.id)?;
            (*drawn_from == key).then(|| Arc::clone(block))
        })
    });
    if let Some(block) = cached {
        return block;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut hit_rows: Vec<HitRowEntry> = Vec::new();
    let mut media_anchors: Vec<LogicalMediaAnchor> = Vec::new();
    let prompt_lines_count = render_turn(
        &mut lines,
        &mut hit_rows,
        &mut media_anchors,
        t_idx,
        turn,
        app,
        focused,
        width,
        kitty,
    );
    let block = Arc::new(CachedTurnRender {
        lines,
        prompt_lines_count,
        hit_rows,
        media_anchors,
    });

    if let Some(key) = key {
        // Drawing may have found out sizes that are part of the fingerprint.
        let key = match has_media || !block.media_anchors.is_empty() {
            true => fingerprint(kitty, true),
            false => key,
        };
        TURN_RENDER_CACHE.with_borrow_mut(|map| {
            map.insert(turn.id.clone(), (key, Arc::clone(&block)));
            if map.len() > MIN_TURN_RENDER_CACHE.max(app.turns.len() * 2) {
                map.retain(|id, _| app.turns.iter().any(|turn| turn.id == *id));
            }
        });
    }

    block
}

fn cached_render_markdown(
    turn_id: &str,
    reply: &str,
    max_width: u16,
    theme: &Theme,
    keep: bool,
) -> Arc<Vec<RichLine>> {
    let mut hasher = DefaultHasher::new();
    reply.hash(&mut hasher);
    let key = (
        turn_id.to_string(),
        hasher.finish(),
        max_width,
        theme.cache_key(),
    );
    let cached = if keep {
        TURN_MD_CACHE.with_borrow(|map| map.get(&key).cloned())
    } else {
        STREAMING_MD_CACHE.with_borrow(|last| {
            let (last_key, lines) = last.as_ref()?;
            (*last_key == key).then(|| Arc::clone(lines))
        })
    };
    if let Some(lines) = cached {
        return lines;
    }
    let built = Arc::new(render_markdown_for_timeline_rich(
        reply,
        Some(max_width.max(1) as usize),
        theme,
    ));
    if keep {
        TURN_MD_CACHE.with_borrow_mut(|map| {
            if map.len() >= MAX_TURN_MD_CACHE {
                map.clear();
            }
            map.insert(key, Arc::clone(&built));
        });
    } else {
        STREAMING_MD_CACHE.set(Some((key, Arc::clone(&built))));
    }
    built
}

fn wrap_line(line: Line<'static>, max_width: usize) -> Vec<Line<'static>> {
    wrap_hanging(line.spans, max_width)
        .into_iter()
        .map(Line::from)
        .collect()
}

fn push_wrapped(lines: &mut Vec<Line<'static>>, line: Line<'static>, width: u16) {
    lines.extend(wrap_line(line, width.max(1) as usize));
}

/// A line of buttons, whose hits are those from `first_hit` on. Buttons without room go to the next
/// line as a whole, and their hits with them.
fn push_button_bar(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut [HitRowEntry],
    first_hit: usize,
    spans: Vec<Span<'static>>,
    width: u16,
) {
    let indent = spans.first().cloned().unwrap_or_default();
    let indent_w = indent.width() as u16;
    let mut rows = vec![Vec::new()];
    // Where each span would be on one line, and where it is.
    let mut places = Vec::new();
    let (mut flat, mut col) = (0u16, 0u16);
    for span in spans {
        let w = span.width() as u16;
        if col + w > width && col > indent_w {
            rows.push(vec![indent.clone()]);
            col = indent_w;
            if span.content.trim().is_empty() {
                flat += w;
                continue;
            }
        }
        places.push((flat, rows.len() - 1, col));
        flat += w;
        col += w;
        rows.last_mut().unwrap().push(span);
    }
    for (row, cols, _) in &mut hit_rows[first_hit..] {
        let Some((start, end)) = cols else { continue };
        if let Some((_, line, at)) = places.iter().find(|(flat, ..)| flat == start) {
            *row = lines.len() + line;
            (*start, *end) = (*at, at + (*end - *start));
        }
    }
    lines.extend(rows.into_iter().map(Line::from));
}

fn push_wrapped_rich(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    rich: RichLine,
    width: u16,
) {
    for wrapped in wrap_rich_line(rich, width.max(1) as usize) {
        let row = lines.len();
        for link in wrapped.links {
            hit_rows.push((
                row,
                Some((link.col_start, link.col_end)),
                TimelineHit::OpenLink(link.target),
            ));
        }
        lines.push(wrapped.line);
    }
}

pub type HitRowEntry = (usize, Option<(u16, u16)>, TimelineHit);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaControlAction {
    TogglePlay,
    SeekBack,
    SeekFwd,
    ToggleMute,
    ToggleRepeat,
    CompareTab(usize),
    PdfPrev,
    PdfNext,
    OpenSource(String),
    OpenCompare {
        path: String,
        before: Option<String>,
        after: Option<String>,
        mode: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineHit {
    Thought(usize),
    ToolGroup(usize),
    ToolBatch {
        turn_idx: usize,
        batch_idx: usize,
    },
    Tool {
        turn_idx: usize,
        tool_id: String,
    },
    Plan(usize),
    LoadEarlier,
    FileCitation(String),
    UserPromptToggle(usize),
    TeamReportsToggle(usize),
    Message {
        turn_idx: usize,
        role: MessageRole,
    },
    OpenLink(String),
    OpenAttachment(String),
    MediaControl {
        slot_id: u32,
        action: MediaControlAction,
    },
}

/// Media placement descriptor computed during timeline render (used by kitty_media.rs).
#[derive(Debug, Clone)]
pub struct VisibleMediaSlot {
    pub screen_row: u16,
    pub screen_col: u16,
    pub cols: u16,
    pub rows: u16,
    pub total_cols: u16,
    pub total_rows: u16,
    pub crop_top_rows: u16,
    pub kind: VisibleMediaKind,
    pub allow_when_overlay: bool,
    pub redraw_tag: u64,
}

#[derive(Debug, Clone)]
pub enum VisibleMediaKind {
    Syw {
        slot_id: u32,
    },
    ImageFile {
        path: String,
    },
    InlinePng {
        key: &'static str,
        png: &'static [u8],
        centered_2row: bool,
    },
}

#[derive(Clone)]
pub struct LogicalMediaAnchor {
    line_start: usize,
    cols: u16,
    rows: u16,
    col_offset: u16,
    kind: VisibleMediaKind,
}

/// Some lines of the timeline that are drawn, and kept, together.
struct Segment {
    start: usize,
    turn_idx: Option<usize>,
    block: Arc<CachedTurnRender>,
}

struct TimelineLayout {
    segments: Vec<Segment>,
    /// For each turn, where its prompt starts and ends.
    prompt_ranges: Vec<(usize, usize)>,
    total_lines: usize,
}

impl TimelineLayout {
    fn push(&mut self, turn_idx: Option<usize>, block: Arc<CachedTurnRender>) {
        let start = self.total_lines;
        self.total_lines += block.lines.len();
        self.segments.push(Segment {
            start,
            turn_idx,
            block,
        });
    }

    fn push_text(&mut self, text: Vec<Line<'static>>, width: u16, hit: Option<TimelineHit>) {
        let mut lines = Vec::new();
        for line in text {
            push_wrapped(&mut lines, line, width);
        }
        let clickable_rows = lines.len();
        lines.push(Line::from(""));
        let hit_rows = hit
            .map(|h| (0..clickable_rows).map(|r| (r, None, h.clone())).collect())
            .unwrap_or_default();
        self.push(
            None,
            Arc::new(CachedTurnRender {
                lines,
                prompt_lines_count: 0,
                hit_rows,
                media_anchors: Vec::new(),
            }),
        );
    }
}

fn layout_timeline(app: &AppState, width: u16, kitty: &mut KittyMediaManager) -> TimelineLayout {
    let t = &app.theme;
    let mut layout = TimelineLayout {
        segments: Vec::with_capacity(app.turns.len() + 4),
        prompt_ranges: Vec::with_capacity(app.turns.len()),
        total_lines: 0,
    };
    let note = |text: String, color| {
        let style = Style::default().fg(color).add_modifier(Modifier::ITALIC);
        vec![Line::from(Span::styled(text, style))]
    };
    if app.hidden_earlier_turns > 0 {
        let banner = if app.history_prefetch_in_flight {
            "  … loading earlier turns".to_string()
        } else {
            format!(
                "  ↑ {} earlier turn(s) — scroll up or click to load",
                app.hidden_earlier_turns
            )
        };
        layout.push_text(note(banner, t.muted), width, Some(TimelineHit::LoadEarlier));
    }
    let open_error = app.open_error.as_deref();
    if app.turns.is_empty() && open_error.is_none() {
        let title = Style::default().fg(t.orange).add_modifier(Modifier::BOLD);
        let welcome = vec![
            Line::from(""),
            Line::from(vec![
                Span::styled("  eixo ", title),
                Span::styled("ready", Style::default().fg(t.green)),
            ]),
            Line::from(Span::styled(
                "  Type a prompt below, / commands, // harness commands, @ files, Ctrl+H menu, Alt+A harness, Alt+M model.",
                Style::default().fg(t.muted),
            )),
        ];
        layout.push_text(welcome, width, None);
    }
    let mut prev_harness: Option<&str> = None;
    for (t_idx, turn) in app.turns.iter().enumerate() {
        if let Some(harness) = turn.harness.as_deref() {
            if prev_harness.is_some_and(|prev| prev != harness) {
                let name = sanitize_terminal_text(harness);
                let divider = format!("  ─── Switched harness to {name} ───");
                layout.push_text(note(divider, t.yellow), width, None);
            }
            prev_harness = Some(harness);
        }
        let focused = app.focused_turn == Some(t_idx);
        let block = render_turn_cached(t_idx, turn, app, focused, width, kitty);
        let start = layout.total_lines;
        layout
            .prompt_ranges
            .push((start, start + block.prompt_lines_count));
        layout.push(Some(t_idx), block);
    }
    if let Some(error) = open_error {
        let bold = Style::default().fg(t.red).add_modifier(Modifier::BOLD);
        let mut lines = vec![
            Line::from(""),
            Line::from(Span::styled("  The session could not be opened", bold)),
        ];
        let error = sanitize_terminal_text(error);
        lines.extend(error.lines().map(|line| Line::from(format!("  {line}"))));
        let retry = Span::styled(
            "  Send a prompt to try again.",
            Style::default().fg(t.muted),
        );
        lines.push(Line::from(retry));
        layout.push_text(lines, width, None);
    }
    layout
}

/// The whole timeline, as `render_timeline` lays it out.
#[cfg(test)]
pub fn build_timeline_lines(
    app: &AppState,
    width: u16,
    kitty: &mut KittyMediaManager,
) -> (
    Vec<Line<'static>>,
    Vec<usize>,
    Vec<HitRowEntry>,
    Vec<LogicalMediaAnchor>,
) {
    let layout = layout_timeline(app, width, kitty);
    let mut lines = Vec::new();
    let mut hit_rows = Vec::new();
    let mut anchors = Vec::new();
    for Segment { start, block, .. } in &layout.segments {
        lines.extend(block.lines.iter().cloned());
        for (row, cols, hit) in &block.hit_rows {
            hit_rows.push((start + row, *cols, hit.clone()));
        }
        for anchor in &block.media_anchors {
            let mut anchor = anchor.clone();
            anchor.line_start += start;
            anchors.push(anchor);
        }
    }
    let prompts = layout.prompt_ranges.iter().map(|r| r.0).collect();
    (lines, prompts, hit_rows, anchors)
}

fn detect_direct_media_kind(path: &str) -> Option<&'static str> {
    let ext = PathBuf::from(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    match ext.as_str() {
        "mp4" | "webm" | "mov" | "mkv" | "m4v" | "avi" | "mpeg" | "mpg" => Some("video"),
        "wav" | "mp3" | "ogg" | "flac" | "m4a" | "aac" | "opus" => Some("audio"),
        "pdf" => Some("pdf"),
        _ => None,
    }
}

fn push_mermaid_box(
    lines: &mut Vec<Line<'static>>,
    title: Option<&str>,
    diagram: &MermaidDiagram,
    width: u16,
    theme: &Theme,
) {
    let mut header_spans = vec![Span::styled(
        "  ┌─ mermaid",
        Style::default().fg(theme.muted),
    )];
    if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
        header_spans.push(Span::styled(" · ", Style::default().fg(theme.border)));
        header_spans.push(Span::styled(
            format!("{} ", sanitize_terminal_text(t)),
            Style::default()
                .fg(theme.fg_bright)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        header_spans.push(Span::styled(" ", Style::default().fg(theme.muted)));
    }
    push_wrapped(lines, Line::from(header_spans), width);

    for styled_row in style_mermaid_lines(diagram, theme) {
        let mut row_spans = Vec::with_capacity(styled_row.len() + 1);
        row_spans.push(Span::styled("  │ ", Style::default().fg(theme.border)));
        row_spans.extend(styled_row);
        push_wrapped(lines, Line::from(row_spans), width);
    }
    push_wrapped(
        lines,
        Line::from(Span::styled("  └─", Style::default().fg(theme.muted))),
        width,
    );
}

fn viewport_media_max_rows(kind: &str, viewport_height: u16) -> u16 {
    let vh = viewport_height.max(16) as f32;
    match kind {
        "audio" => (vh * 0.20).round().clamp(4.0, 7.0) as u16,
        "pdf" => (vh * 0.65).round().clamp(8.0, 28.0) as u16,
        _ => (vh * 0.52).round().clamp(6.0, 22.0) as u16,
    }
}

fn push_image_size_and_open_bar(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    dims: Option<(u32, u32)>,
    open_hit: TimelineHit,
    col_offset: u16,
    width: u16,
    theme: &Theme,
) {
    let line_idx = lines.len();
    let first_hit = hit_rows.len();
    let compact = width < 60;
    let indent = " ".repeat(col_offset as usize);
    let dim_label = match dims {
        Some((w, h)) if w > 0 && h > 0 => format!("{w}×{h} · "),
        _ => String::new(),
    };
    let open_lbl = if compact {
        "[↗ Open]"
    } else {
        "[Open original]"
    };
    let o_s = col_offset + dim_label.width() as u16;
    let o_e = o_s + open_lbl.width() as u16;
    hit_rows.push((line_idx, Some((o_s, o_e)), open_hit));
    let mut spans = vec![Span::raw(indent)];
    if !dim_label.is_empty() {
        spans.push(Span::styled(dim_label, Style::default().fg(theme.muted)));
    }
    spans.push(Span::styled(
        open_lbl,
        Style::default()
            .fg(theme.cyan)
            .add_modifier(Modifier::UNDERLINED),
    ));
    push_button_bar(lines, hit_rows, first_hit, spans, width);
}

#[allow(clippy::too_many_arguments)]
fn push_image_block(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    media_anchors: &mut Vec<LogicalMediaAnchor>,
    alt: &str,
    raw_path: &str,
    col_offset: u16,
    max_width: u16,
    viewport_height: u16,
    turn: &TurnState,
    app: &AppState,
    kitty: &mut KittyMediaManager,
) {
    let resolved =
        percent_decode_uri_path(raw_path).unwrap_or_else(|| resolve_link_path(raw_path, &app.cwd));
    let path_str = resolved.to_string_lossy().to_string();

    if let Some(media_kind) = detect_direct_media_kind(&path_str) {
        match kitty.ensure_direct_media_slot(&path_str, media_kind) {
            DirectMediaStatus::Ready(slot_id) => {
                push_syw_block(
                    lines,
                    hit_rows,
                    media_anchors,
                    slot_id,
                    12,
                    max_width,
                    viewport_height,
                    &app.theme,
                    kitty,
                );
                push_syw_ctrl(lines, hit_rows, slot_id, max_width, &app.theme, kitty);
            }
            DirectMediaStatus::Loading => {
                let clean_alt = if alt.is_empty() { media_kind } else { alt };
                let indent = " ".repeat(col_offset as usize);
                push_wrapped(
                    lines,
                    Line::from(Span::styled(
                        format!("{indent}⟳ Preparing {media_kind} preview: {clean_alt}…"),
                        Style::default()
                            .fg(app.theme.muted)
                            .add_modifier(Modifier::ITALIC),
                    )),
                    max_width,
                );
            }
            DirectMediaStatus::Failed(reason) => {
                let clean_alt = if alt.is_empty() { media_kind } else { alt };
                let indent = " ".repeat(col_offset as usize);
                let row_idx = lines.len();
                push_wrapped(
                    lines,
                    Line::from(vec![
                        Span::styled(
                            format!("{indent}[{media_kind}: {clean_alt} · {reason}] "),
                            Style::default().fg(app.theme.yellow),
                        ),
                        Span::styled(
                            "open",
                            Style::default()
                                .fg(app.theme.accent)
                                .add_modifier(Modifier::UNDERLINED),
                        ),
                    ]),
                    max_width,
                );
                for r in row_idx..lines.len() {
                    hit_rows.push((r, None, TimelineHit::OpenAttachment(path_str.clone())));
                }
            }
        }
        return;
    }

    let dims = turn
        .media_sizes
        .get(raw_path)
        .or_else(|| turn.media_sizes.get(&path_str))
        .copied()
        .or_else(|| kitty.cached_dimensions(&path_str));
    if !kitty.enabled || dims.is_none() {
        let dim_txt = dims
            .map(|(w, h)| format!("{w}×{h}"))
            .unwrap_or_else(|| "image".into());
        let clean_alt = if alt.is_empty() { "image" } else { alt };
        let open_lbl = if max_width < 60 {
            "[↗ Open]"
        } else {
            "[Open original]"
        };
        let indent = " ".repeat(col_offset as usize);
        let row_idx = lines.len();
        push_wrapped(
            lines,
            Line::from(vec![
                Span::styled(
                    format!("{indent}[image: {clean_alt} · {dim_txt}] "),
                    Style::default().fg(app.theme.cyan),
                ),
                Span::styled(
                    open_lbl,
                    Style::default()
                        .fg(app.theme.cyan)
                        .add_modifier(Modifier::UNDERLINED),
                ),
            ]),
            max_width,
        );
        for r in row_idx..lines.len() {
            hit_rows.push((r, None, TimelineHit::OpenAttachment(path_str.clone())));
        }
        return;
    }
    let (iw, ih) = dims.unwrap();
    let max_cols = max_width.saturating_sub(col_offset + 2).max(12);
    let max_rows = viewport_media_max_rows("image", viewport_height);
    let (cols, rows) = fit_image_cells(iw, ih, max_cols, max_rows);
    let start_line = lines.len();
    media_anchors.push(LogicalMediaAnchor {
        line_start: start_line,
        cols,
        rows,
        col_offset,
        kind: VisibleMediaKind::ImageFile {
            path: path_str.clone(),
        },
    });
    for _ in 0..rows {
        let r = lines.len();
        hit_rows.push((r, None, TimelineHit::OpenAttachment(path_str.clone())));
        lines.push(Line::from(""));
    }
    push_image_size_and_open_bar(
        lines,
        hit_rows,
        Some((iw, ih)),
        TimelineHit::OpenAttachment(path_str),
        col_offset,
        max_width,
        &app.theme,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_syw_block(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    media_anchors: &mut Vec<LogicalMediaAnchor>,
    slot_id: u32,
    fallback_rows: u16,
    max_width: u16,
    viewport_height: u16,
    theme: &Theme,
    kitty: &mut KittyMediaManager,
) {
    let meta = kitty.cached_syw(slot_id);
    if let Some(ref m) = meta {
        if m.kind == "mermaid" && (!m.styled_lines.is_empty() || !m.text_lines.is_empty()) {
            let diagram = MermaidDiagram {
                plain: m.text_lines.clone(),
                styled: m.styled_lines.clone(),
                kind: m.diagram_kind.clone(),
            };
            push_mermaid_box(lines, m.title.as_deref(), &diagram, max_width, theme);
            return;
        }
    }
    let max_cols = max_width.saturating_sub(4).max(12);
    let (cols, rows, title, kind, source_for_click) = match &meta {
        Some(m) => {
            let max_rows = viewport_media_max_rows(&m.kind, viewport_height);
            let (dyn_cols, dyn_rows) = kitty.dynamic_slot_cells(slot_id, max_cols, max_rows);
            let open_target = if m.kind == "image" {
                m.source.clone().or_else(|| m.png.clone())
            } else {
                None
            };
            (
                dyn_cols,
                dyn_rows.max(1),
                m.title
                    .clone()
                    .unwrap_or_else(|| format!("media:{slot_id}")),
                m.kind.clone(),
                open_target,
            )
        }
        None => (
            max_cols.min(40),
            fallback_rows
                .max(1)
                .min(viewport_media_max_rows("image", viewport_height)),
            format!("media:{slot_id}"),
            "image".into(),
            None,
        ),
    };
    if !kitty.enabled || meta.is_none() {
        push_wrapped(
            lines,
            Line::from(Span::styled(
                format!("  [media {kind}: {title} · {cols}×{rows} cells]"),
                Style::default().fg(theme.cyan),
            )),
            max_width,
        );
        return;
    }
    let start_line = lines.len();
    media_anchors.push(LogicalMediaAnchor {
        line_start: start_line,
        cols,
        rows,
        col_offset: 2,
        kind: VisibleMediaKind::Syw { slot_id },
    });
    for _ in 0..rows {
        let r = lines.len();
        if let Some(ref src) = source_for_click {
            hit_rows.push((r, None, TimelineHit::OpenAttachment(src.clone())));
        }
        lines.push(Line::from(""));
    }
}

/// The file to show in place of a slot that is gone. The ids start again when `/tmp` was
/// emptied, so a slot can also be there and belong to another picture.
fn original_of_lost_slot(
    turn: &TurnState,
    slot_id: u32,
    kitty: &mut KittyMediaManager,
) -> Option<String> {
    let recorded = turn.media_sources.get(&slot_id);
    let slot = kitty.cached_syw(slot_id);
    let source = slot.as_ref().and_then(|s| s.source.as_ref());
    let is_there = slot.as_ref().is_some_and(|slot| {
        let mut files = slot.png.iter().chain(&slot.frames_dir);
        (recorded.is_none() || recorded == source) && files.all(|f| Path::new(f).exists())
    });
    (!is_there).then(|| recorded.or(source).cloned()).flatten()
}

fn push_syw_ctrl(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    slot_id: u32,
    width: u16,
    theme: &Theme,
    kitty: &mut KittyMediaManager,
) {
    let meta = kitty.cached_syw(slot_id);
    let Some(m) = meta else {
        return;
    };
    let line_idx = lines.len();
    let first_hit = hit_rows.len();
    let compact = width < 60;
    let medium = width < 86;

    if m.kind == "image" {
        let Some(src) = m.source.clone().or_else(|| m.png.clone()) else {
            return;
        };
        let resolved_dims = match (m.orig_width, m.orig_height) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
            _ => kitty
                .cached_dimensions(&src)
                .or_else(|| m.png.as_deref().and_then(|p| kitty.cached_dimensions(p))),
        };
        push_image_size_and_open_bar(
            lines,
            hit_rows,
            resolved_dims,
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::OpenSource(src),
            },
            2,
            width,
            theme,
        );
    } else if m.kind == "compare" {
        let active = kitty.compare_tabs.get(&slot_id).copied().unwrap_or(0);
        let tab_style = |i: usize| {
            if i == active {
                Style::default()
                    .fg(theme.accent_fg)
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.fg_soft)
            }
        };
        let t0 = if compact { " Side " } else { " Side-by-Side " };
        let t1 = " Before ";
        let t2 = " After ";
        let sep = if compact { " " } else { "  " };
        let sep_w = sep.width() as u16;
        let open_lbl = if compact {
            "[↗ Open]"
        } else {
            "[Open original]"
        };
        // Open the original full-res file matching the active tab!
        let open_target = match active {
            1 => m
                .before
                .clone()
                .or_else(|| m.views.get(1).cloned())
                .or_else(|| m.source.clone()),
            2 => m.source.clone().or_else(|| m.views.get(2).cloned()),
            _ => m
                .views
                .first()
                .cloned()
                .or_else(|| m.png.clone())
                .or_else(|| m.source.clone()),
        };
        let active_dims = match active {
            1 => m.before.as_deref().and_then(|p| kitty.cached_dimensions(p)),
            2 => m.source.as_deref().and_then(|p| kitty.cached_dimensions(p)),
            _ => match (m.orig_width, m.orig_height) {
                (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
                _ => open_target
                    .as_deref()
                    .and_then(|p| kitty.cached_dimensions(p)),
            },
        };

        let mut col = 2u16;
        let c0_s = col;
        let c0_e = c0_s + t0.width() as u16;
        col = c0_e + sep_w;
        let c1_s = col;
        let c1_e = c1_s + t1.width() as u16;
        col = c1_e + sep_w;
        let c2_s = col;
        let c2_e = c2_s + t2.width() as u16;
        col = c2_e + sep_w;

        hit_rows.push((
            line_idx,
            Some((c0_s, c0_e)),
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::CompareTab(0),
            },
        ));
        hit_rows.push((
            line_idx,
            Some((c1_s, c1_e)),
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::CompareTab(1),
            },
        ));
        hit_rows.push((
            line_idx,
            Some((c2_s, c2_e)),
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::CompareTab(2),
            },
        ));

        let mut spans = vec![
            Span::raw("  "),
            Span::styled(t0, tab_style(0)),
            Span::raw(sep),
            Span::styled(t1, tab_style(1)),
            Span::raw(sep),
            Span::styled(t2, tab_style(2)),
        ];
        if let Some(src) = open_target {
            spans.push(Span::raw(sep));
            if !compact {
                if let Some((dw, dh)) = active_dims.filter(|&(w, h)| w > 0 && h > 0) {
                    let dlbl = format!("{dw}×{dh} · ");
                    col += dlbl.width() as u16;
                    spans.push(Span::styled(dlbl, Style::default().fg(theme.muted)));
                }
            }
            let o_s = col;
            let o_e = o_s + open_lbl.width() as u16;
            let compare_mode = match active {
                1 => "before",
                2 => "after",
                _ => "side",
            }
            .to_string();
            hit_rows.push((
                line_idx,
                Some((o_s, o_e)),
                TimelineHit::MediaControl {
                    slot_id,
                    action: MediaControlAction::OpenCompare {
                        path: src,
                        before: m.before.clone(),
                        after: m.source.clone(),
                        mode: compare_mode,
                    },
                },
            ));
            spans.push(Span::styled(
                open_lbl,
                Style::default()
                    .fg(theme.cyan)
                    .add_modifier(Modifier::UNDERLINED),
            ));
        }
        push_button_bar(lines, hit_rows, first_hit, spans, width);
    } else if m.kind == "video" || m.kind == "audio" {
        let is_video = m.kind == "video";
        let (playing, cur, muted, repeat) = if is_video {
            let vs = kitty.videos.get(&slot_id);
            (
                vs.is_some_and(|v| v.playing),
                vs.map(|v| v.current_secs()).unwrap_or(0.0),
                vs.map(|v| v.muted).unwrap_or(true), // Muted by default
                vs.is_some_and(|v| v.repeat),
            )
        } else {
            let au = kitty.audios.get(&slot_id);
            (
                au.is_some_and(|a| a.playing),
                au.map(|a| a.current_secs()).unwrap_or(0.0),
                false,
                au.is_some_and(|a| a.repeat),
            )
        };
        let dur = m.duration.unwrap_or(0.0);
        let play_lbl = if compact || medium {
            if playing {
                "[⏸]".to_string()
            } else {
                "[▶]".to_string()
            }
        } else if playing {
            "[ ⏸ Pause ]".to_string()
        } else {
            "[ ▶ Play ]".to_string()
        };
        let pct = if dur > 0.0 {
            (cur / dur).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bar_len: usize = if compact {
            0
        } else if medium {
            8
        } else {
            14
        };
        let mid_txt = if bar_len == 0 {
            format!(" {cur:.1}/{dur:.1}s ")
        } else {
            let bar_pos = (pct * bar_len as f32).round() as usize;
            let bar = format!(
                "{}●{}",
                "━".repeat(bar_pos),
                "─".repeat(bar_len.saturating_sub(bar_pos))
            );
            format!(" {cur:.1}/{dur:.1}s {bar} ")
        };
        let back_lbl = if compact { "[-1]" } else { "[-1s]" };
        let fwd_lbl = if compact { "[+1]" } else { "[+1s]" };
        let mute_lbl = if compact || medium {
            if muted {
                "[🔇]"
            } else {
                "[🔊]"
            }
        } else if muted {
            "[🔇 Muted]"
        } else {
            "[🔊 Sound]"
        };
        let repeat_lbl = if compact || medium {
            "[↻]"
        } else if repeat {
            "[↻ Loop:On]"
        } else {
            "[↻ Loop]"
        };
        let open_lbl = if compact || medium {
            "[↗ Open]"
        } else {
            "[Open original]"
        };

        let mut col = 2u16;
        let mut spans = vec![Span::raw("  ")];

        let p_s = col;
        let p_e = p_s + play_lbl.width() as u16;
        hit_rows.push((
            line_idx,
            Some((p_s, p_e)),
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::TogglePlay,
            },
        ));
        spans.push(Span::styled(play_lbl, Style::default().fg(theme.green)));
        col = p_e;

        spans.push(Span::styled(
            mid_txt.clone(),
            Style::default().fg(theme.fg_soft),
        ));
        col += mid_txt.width() as u16;

        let b_s = col;
        let b_e = b_s + back_lbl.width() as u16;
        hit_rows.push((
            line_idx,
            Some((b_s, b_e)),
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::SeekBack,
            },
        ));
        spans.push(Span::styled(back_lbl, Style::default().fg(theme.accent)));
        col = b_e;

        if !compact {
            spans.push(Span::raw(" "));
            col += 1;
        }
        let f_s = col;
        let f_e = f_s + fwd_lbl.width() as u16;
        hit_rows.push((
            line_idx,
            Some((f_s, f_e)),
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::SeekFwd,
            },
        ));
        spans.push(Span::styled(fwd_lbl, Style::default().fg(theme.accent)));
        col = f_e;

        if is_video {
            spans.push(Span::raw(" "));
            col += 1;
            let m_s = col;
            let m_e = m_s + mute_lbl.width() as u16;
            hit_rows.push((
                line_idx,
                Some((m_s, m_e)),
                TimelineHit::MediaControl {
                    slot_id,
                    action: MediaControlAction::ToggleMute,
                },
            ));
            let mute_style = if muted {
                Style::default().fg(theme.yellow)
            } else {
                Style::default()
                    .fg(theme.green)
                    .add_modifier(Modifier::BOLD)
            };
            spans.push(Span::styled(mute_lbl, mute_style));
            col = m_e;
        }

        spans.push(Span::raw(" "));
        col += 1;
        let r_s = col;
        let r_e = r_s + repeat_lbl.width() as u16;
        hit_rows.push((
            line_idx,
            Some((r_s, r_e)),
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::ToggleRepeat,
            },
        ));
        let repeat_style = if repeat {
            Style::default()
                .fg(theme.accent_fg)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted)
        };
        spans.push(Span::styled(repeat_lbl, repeat_style));
        col = r_e;

        if let Some(ref src) = m.source {
            spans.push(Span::raw(" "));
            col += 1;
            if is_video && !compact && !medium {
                if let (Some(vw), Some(vh)) = (m.orig_width, m.orig_height) {
                    if vw > 0 && vh > 0 {
                        let vdim = format!("{vw}×{vh} · ");
                        col += vdim.width() as u16;
                        spans.push(Span::styled(vdim, Style::default().fg(theme.muted)));
                    }
                }
            }
            let o_s = col;
            let o_e = o_s + open_lbl.width() as u16;
            hit_rows.push((
                line_idx,
                Some((o_s, o_e)),
                TimelineHit::MediaControl {
                    slot_id,
                    action: MediaControlAction::OpenSource(src.clone()),
                },
            ));
            spans.push(Span::styled(
                open_lbl,
                Style::default()
                    .fg(theme.cyan)
                    .add_modifier(Modifier::UNDERLINED),
            ));
        }
        push_button_bar(lines, hit_rows, first_hit, spans, width);
    } else if m.kind == "pdf" {
        let (cur_idx, total) = kitty.current_pdf_page(slot_id);
        let page_num = cur_idx + 1;
        let total_disp = total.max(1);
        let prev_lbl = if compact { "[◀]" } else { "[ ◀ Prev ]" };
        let mid_txt = if compact {
            format!(" {page_num}/{total_disp} ")
        } else {
            format!("  Page {page_num} / {total_disp}  ")
        };
        let next_lbl = if compact { "[▶]" } else { "[ Next ▶ ]" };
        let open_lbl = if compact {
            "[↗ Open]"
        } else {
            "[Open original]"
        };
        let pdf_dim = if !compact {
            match (m.orig_width, m.orig_height) {
                (Some(pw), Some(ph)) if pw > 0 && ph > 0 => format!("{pw}×{ph} · "),
                _ => String::new(),
            }
        } else {
            String::new()
        };
        let p_s = 2u16;
        let p_e = p_s + prev_lbl.width() as u16;
        let n_s = p_e + mid_txt.width() as u16;
        let n_e = n_s + next_lbl.width() as u16;
        let gap_w = if compact { 1u16 } else { 2u16 };
        let o_s = n_e + gap_w + pdf_dim.width() as u16;
        let o_e = o_s + open_lbl.width() as u16;
        hit_rows.push((
            line_idx,
            Some((p_s, p_e)),
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::PdfPrev,
            },
        ));
        hit_rows.push((
            line_idx,
            Some((n_s, n_e)),
            TimelineHit::MediaControl {
                slot_id,
                action: MediaControlAction::PdfNext,
            },
        ));
        let prev_style = if cur_idx > 0 {
            Style::default().fg(theme.accent)
        } else {
            Style::default().fg(theme.muted)
        };
        let next_style = if cur_idx + 1 < total_disp {
            Style::default().fg(theme.accent)
        } else {
            Style::default().fg(theme.muted)
        };
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(prev_lbl, prev_style),
            Span::styled(
                mid_txt,
                Style::default()
                    .fg(theme.fg_soft)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(next_lbl, next_style),
        ];
        if let Some(ref src) = m.source {
            hit_rows.push((
                line_idx,
                Some((o_s, o_e)),
                TimelineHit::MediaControl {
                    slot_id,
                    action: MediaControlAction::OpenSource(src.clone()),
                },
            ));
            spans.push(Span::raw(if compact { " " } else { "  " }));
            if !pdf_dim.is_empty() {
                spans.push(Span::styled(pdf_dim, Style::default().fg(theme.muted)));
            }
            spans.push(Span::styled(
                open_lbl,
                Style::default()
                    .fg(theme.cyan)
                    .add_modifier(Modifier::UNDERLINED),
            ));
        }
        push_button_bar(lines, hit_rows, first_hit, spans, width);
    }
}

/// Reports of executors that came with the prompt, or instead of one: a line for each, and the
/// whole text when opened.
fn render_team_reports(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    t_idx: usize,
    turn: &TurnState,
    app: &AppState,
    width: u16,
) {
    if turn.team_reports.is_empty() {
        return;
    }
    let t = &app.theme;
    let reports = sanitize_terminal_text(&turn.team_reports);
    let heads = crate::team::report::heads(&reports);
    let mark = if turn.team_reports_expanded {
        "▾"
    } else {
        "▸"
    };
    let start = lines.len();
    for (at, head) in heads.iter().enumerate() {
        let lead = if at == 0 { mark } else { " " };
        let (who, rest) = head.split_once(" · ").unwrap_or((head, ""));
        let mut spans = vec![
            Span::styled(format!("{lead} "), Style::default().fg(t.cyan)),
            Span::styled(
                who.to_string(),
                Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
            ),
        ];
        if !rest.is_empty() {
            let rest = format!(" · {rest}");
            let room = (width as usize).saturating_sub(2 + who.width());
            let style = Style::default().fg(t.muted);
            spans.push(Span::styled(truncate_display(&rest, room), style));
        }
        push_wrapped(lines, Line::from(spans), width);
    }
    for row in start..lines.len() {
        hit_rows.push((row, None, TimelineHit::TeamReportsToggle(t_idx)));
    }
    if turn.team_reports_expanded {
        for line in reports.lines() {
            let style = Style::default().fg(t.fg_soft);
            let line = Line::from(Span::styled(format!("  {line}"), style));
            push_wrapped(lines, line, width);
        }
    }
    if !turn.user_prompt.is_empty() {
        lines.push(Line::from(""));
    }
}

fn render_turn(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    media_anchors: &mut Vec<LogicalMediaAnchor>,
    t_idx: usize,
    turn: &TurnState,
    app: &AppState,
    focused: bool,
    width: u16,
    kitty: &mut KittyMediaManager,
) -> usize {
    let t = &app.theme;
    let prompt_block_start = lines.len();
    let prompt_marker = if focused { "❯ " } else { "› " };
    render_team_reports(lines, hit_rows, t_idx, turn, app, width);
    let clean_prompt = sanitize_terminal_text(&turn.user_prompt);
    let mut prompt_lines: Vec<RichLine> = Vec::new();
    let prompt_style = Style::default()
        .fg(t.selection_fg)
        .bg(t.selection_bg)
        .add_modifier(Modifier::BOLD);
    for (i, pline) in clean_prompt.lines().enumerate() {
        let prefix = if i == 0 { prompt_marker } else { "  " };
        let rich = prefix_rich_line(
            vec![Span::styled(
                prefix.to_string(),
                Style::default().fg(t.orange).add_modifier(Modifier::BOLD),
            )],
            render_plain_with_links(pline, prompt_style, t),
        );
        prompt_lines.extend(wrap_rich_line(rich, width.max(1) as usize));
    }
    let push_user_prompt_lines = |lines: &mut Vec<Line<'static>>,
                                  hit_rows: &mut Vec<HitRowEntry>,
                                  iter: std::vec::IntoIter<RichLine>,
                                  limit: Option<usize>| {
        let take_n = limit.unwrap_or(usize::MAX);
        for rl in iter.take(take_n) {
            let row = lines.len();
            let line_w = rl.line.width().min(u16::MAX as usize) as u16;
            for link in rl.links {
                hit_rows.push((
                    row,
                    Some((link.col_start, link.col_end)),
                    TimelineHit::OpenLink(link.target),
                ));
            }
            if line_w > 0 {
                hit_rows.push((
                    row,
                    Some((0, line_w)),
                    TimelineHit::Message {
                        turn_idx: t_idx,
                        role: MessageRole::User,
                    },
                ));
            }
            lines.push(rl.line);
        }
    };
    if !prompt_lines.is_empty() {
        let collapse_limit = crate::state::settings::clamp_collapsed_prompt_lines(
            app.settings.collapsed_prompt_lines,
        );
        let fold_min = if collapse_limit > 0 {
            collapse_limit.saturating_add(3)
        } else {
            usize::MAX
        };
        if prompt_lines.len() >= fold_min && !turn.user_prompt_expanded {
            let hidden = prompt_lines.len() - collapse_limit;
            push_user_prompt_lines(
                lines,
                hit_rows,
                prompt_lines.into_iter(),
                Some(collapse_limit),
            );
            let toggle_start = lines.len();
            push_wrapped(
                lines,
                Line::from(vec![
                    Span::raw("  "),
                    Span::styled(
                        format!("▸ Show full message (+{hidden} lines)"),
                        Style::default()
                            .fg(t.orange)
                            .add_modifier(Modifier::UNDERLINED),
                    ),
                ]),
                width,
            );
            for row in toggle_start..lines.len() {
                hit_rows.push((row, None, TimelineHit::UserPromptToggle(t_idx)));
            }
        } else if prompt_lines.len() >= fold_min {
            push_user_prompt_lines(lines, hit_rows, prompt_lines.into_iter(), None);
            let toggle_start = lines.len();
            push_wrapped(
                lines,
                Line::from(vec![
                    Span::raw("  "),
                    Span::styled(
                        "▾ Show less",
                        Style::default()
                            .fg(t.muted)
                            .add_modifier(Modifier::UNDERLINED),
                    ),
                ]),
                width,
            );
            for row in toggle_start..lines.len() {
                hit_rows.push((row, None, TimelineHit::UserPromptToggle(t_idx)));
            }
        } else {
            push_user_prompt_lines(lines, hit_rows, prompt_lines.into_iter(), None);
        }
    } else if !turn.attachments.is_empty() {
        let prompt_start = lines.len();
        let n = turn.attachments.len();
        push_wrapped(
            lines,
            Line::from(Span::styled(
                format!(
                    "{prompt_marker}Attached {n} item{}",
                    if n == 1 { "" } else { "s" }
                ),
                Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
            )),
            width,
        );
        for (row, line) in lines.iter().enumerate().skip(prompt_start) {
            let line_w = line.width().min(u16::MAX as usize) as u16;
            if line_w > 0 {
                hit_rows.push((
                    row,
                    Some((0, line_w)),
                    TimelineHit::Message {
                        turn_idx: t_idx,
                        role: MessageRole::User,
                    },
                ));
            }
        }
    }

    let prompt_block_end = lines.len().max(prompt_block_start + 1);

    if !turn.attachments.is_empty() {
        lines.push(Line::from(""));
        render_attachments_list(
            lines,
            hit_rows,
            media_anchors,
            &turn.attachments,
            app,
            width,
            kitty,
        );
    }
    lines.push(Line::from(""));

    #[derive(Copy, Clone, PartialEq, Eq)]
    enum SegmentKind {
        Thought,
        Work,
        Steer,
        Assistant,
    }
    let mut prev_kind: Option<SegmentKind> = None;
    let push_segment_gap =
        |lines: &mut Vec<Line<'static>>, prev: Option<SegmentKind>, next: SegmentKind| {
            let same_block = matches!(
                (prev, next),
                (None, _) | (Some(SegmentKind::Thought), SegmentKind::Work)
            );
            if !same_block {
                lines.push(Line::from(""));
            }
        };

    // Not twice, and not a text that still grows.
    let keeps_markdown =
        |is_last: bool| (turn.completed || !is_last) && !is_turn_kept(t_idx, turn, app);

    if !app.settings.compact_thoughts {
        // Inline thoughts mode (default): render each thought, user steering message, and
        // assistant message directly in chronological order, splitting contiguous tool calls
        // around them into independent collapsible batches.
        let segments = turn.work_segments();
        let seg_count = segments.len();
        for (seg_idx, seg) in segments.into_iter().enumerate() {
            let is_last_segment = seg_idx + 1 == seg_count;
            match seg {
                WorkSegment::Thought { text, live } => {
                    push_segment_gap(lines, prev_kind, SegmentKind::Thought);
                    let clean = sanitize_terminal_text(&text);
                    render_inline_thought_block(lines, &clean, live, app, width);
                    prev_kind = Some(SegmentKind::Thought);
                }
                WorkSegment::ToolBatch { batch_idx, tools } => {
                    push_segment_gap(lines, prev_kind, SegmentKind::Work);
                    render_tool_batch(
                        lines,
                        hit_rows,
                        media_anchors,
                        t_idx,
                        batch_idx,
                        &tools,
                        is_last_segment,
                        app,
                        turn,
                        width,
                        kitty,
                    );
                    prev_kind = Some(SegmentKind::Work);
                }
                WorkSegment::Steer {
                    text,
                    attachments,
                    status,
                } => {
                    push_segment_gap(lines, prev_kind, SegmentKind::Steer);
                    render_steer_block(
                        lines,
                        hit_rows,
                        media_anchors,
                        text,
                        attachments,
                        status,
                        app,
                        width,
                        kitty,
                    );
                    prev_kind = Some(SegmentKind::Steer);
                }
                WorkSegment::Assistant { item_id, text } => {
                    push_segment_gap(lines, prev_kind, SegmentKind::Assistant);
                    render_assistant_message_block(
                        lines,
                        hit_rows,
                        media_anchors,
                        turn,
                        item_id,
                        text,
                        keeps_markdown(is_last_segment),
                        app,
                        width,
                        kitty,
                    );
                    prev_kind = Some(SegmentKind::Assistant);
                }
            }
        }
    } else {
        // Compact thoughts mode: tools and thoughts are grouped chronologically in collapsible
        // work logs split around any user steering messages and assistant messages (both of
        // which always render prominently and unfolded in exact chronological order).
        let chunks = collect_compact_work_chunks(turn);
        let work_chunk_count = chunks
            .iter()
            .filter(|c| matches!(c, CompactWorkChunk::Work { .. }))
            .count();
        let use_batch_hit = work_chunk_count > 1;
        let chunk_count = chunks.len();
        for (chunk_idx, chunk) in chunks.into_iter().enumerate() {
            let is_last_chunk = chunk_idx + 1 == chunk_count;
            match chunk {
                CompactWorkChunk::Steer {
                    text,
                    attachments,
                    status,
                } => {
                    push_segment_gap(lines, prev_kind, SegmentKind::Steer);
                    render_steer_block(
                        lines,
                        hit_rows,
                        media_anchors,
                        text,
                        attachments,
                        status,
                        app,
                        width,
                        kitty,
                    );
                    prev_kind = Some(SegmentKind::Steer);
                }
                CompactWorkChunk::Assistant { item_id, text } => {
                    push_segment_gap(lines, prev_kind, SegmentKind::Assistant);
                    render_assistant_message_block(
                        lines,
                        hit_rows,
                        media_anchors,
                        turn,
                        item_id,
                        text,
                        keeps_markdown(is_last_chunk),
                        app,
                        width,
                        kitty,
                    );
                    prev_kind = Some(SegmentKind::Assistant);
                }
                CompactWorkChunk::Work {
                    batch_idx,
                    items: timeline_items,
                } => {
                    if timeline_items.is_empty() {
                        continue;
                    }
                    push_segment_gap(lines, prev_kind, SegmentKind::Work);
                    let chunk_folded = if use_batch_hit {
                        turn.is_batch_folded(batch_idx, app.global_collapsed)
                    } else {
                        turn.is_work_folded(app.global_collapsed)
                    };
                    render_compact_work_items_chunk(
                        lines,
                        hit_rows,
                        media_anchors,
                        t_idx,
                        batch_idx,
                        use_batch_hit,
                        is_last_chunk,
                        turn,
                        app,
                        width,
                        kitty,
                        chunk_folded,
                        timeline_items,
                    );
                    prev_kind = Some(SegmentKind::Work);
                }
            }
        }
    }

    if prev_kind.is_some() && (turn.proposed_plan.is_some() || turn.error.is_some()) {
        lines.push(Line::from(""));
    }

    // Proposed plan card
    if let Some(ref plan) = turn.proposed_plan {
        hit_rows.push((lines.len(), None, TimelineHit::Plan(t_idx)));
        let edge = |text: &str| text.chars().take(width.into()).collect::<String>();
        lines.push(Line::from(Span::styled(
            edge("  ┌─ Proposed Plan (click to view) ────────"),
            Style::default().fg(t.magenta).add_modifier(Modifier::BOLD),
        )));
        for pl in
            render_markdown_with_theme_rich(plan, Some(width.saturating_sub(4).max(1) as usize), t)
        {
            push_wrapped_rich(
                lines,
                hit_rows,
                prefix_rich_line(
                    vec![Span::styled("  │ ", Style::default().fg(t.magenta))],
                    pl,
                ),
                width,
            );
        }
        lines.push(Line::from(Span::styled(
            edge("  └────────────────────────────────────────"),
            Style::default().fg(t.magenta),
        )));
    }

    if let Some(ref err) = turn.error {
        let err = format!("✗ Error: {}", sanitize_terminal_text(err));
        for line in err.lines() {
            push_wrapped(
                lines,
                Line::from(Span::styled(
                    format!("  {line}"),
                    Style::default().fg(t.red).add_modifier(Modifier::BOLD),
                )),
                width,
            );
        }
    }

    let is_last_turn = t_idx + 1 == app.turns.len();
    if is_last_turn && turn.completed && !app.is_running {
        if let Some(ref rec) = app.pending_recovery {
            push_wrapped(
                lines,
                Line::from(vec![
                    Span::styled(
                        format!("  ↻ {} ", rec.countdown_label()),
                        Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        "· /continue to retry now · Esc to cancel",
                        Style::default().fg(t.muted),
                    ),
                ]),
                width,
            );
        } else if turn.status == "interrupted" {
            push_wrapped(
                lines,
                Line::from(Span::styled(
                    "  ↳ Interrupted — run /continue to resume in-place",
                    Style::default().fg(t.muted),
                )),
                width,
            );
        } else if turn.status == "failed" || turn.error.is_some() {
            push_wrapped(
                lines,
                Line::from(Span::styled(
                    "  ↳ Run /continue to retry in-place",
                    Style::default().fg(t.muted),
                )),
                width,
            );
        }
    }

    lines.push(Line::from(""));
    prompt_block_end
}

fn format_tool_verb_target(tool: &ToolItemState) -> (&'static str, String) {
    let running = tool.status == "running";
    let short_fp = tool.file_path.as_deref().map(path_tail);
    let clean_label = one_line(plain_tool_label(&tool.label));
    match tool.action_kind.as_str() {
        "read" => {
            let verb = if running { "Reading" } else { "Read" };
            let target = short_fp.unwrap_or(clean_label);
            (verb, target)
        }
        "edit" => {
            let is_create = clean_label.starts_with("Created ");
            let verb = if is_create {
                if running {
                    "Creating"
                } else {
                    "Created"
                }
            } else if running {
                "Editing"
            } else {
                "Edited"
            };
            let target = short_fp.unwrap_or_else(|| {
                clean_label
                    .strip_prefix("Created ")
                    .or_else(|| clean_label.strip_prefix("Edited "))
                    .unwrap_or(&clean_label)
                    .to_string()
            });
            (verb, target)
        }
        "delete" => {
            let verb = if running { "Deleting" } else { "Deleted" };
            let target = short_fp.unwrap_or_else(|| {
                clean_label
                    .strip_prefix("Deleted ")
                    .unwrap_or(&clean_label)
                    .to_string()
            });
            (verb, target)
        }
        "command" => {
            let verb = if running { "Running" } else { "Ran" };
            let target = tool
                .command
                .as_deref()
                .map(command_row)
                .filter(|s| !s.is_empty())
                .unwrap_or(clean_label);
            (verb, truncate_display(target.trim(), 58))
        }
        "search" => {
            let verb = if running { "Searching" } else { "Searched" };
            let target = clean_label
                .strip_prefix("Search ")
                .unwrap_or(&clean_label)
                .to_string();
            (verb, truncate_display(&target, 52))
        }
        "web" => {
            let verb = if running { "Fetching" } else { "Web" };
            let target = clean_label
                .strip_prefix("Web: ")
                .unwrap_or(&clean_label)
                .to_string();
            (verb, truncate_display(&target, 52))
        }
        "compaction" => {
            let verb = if running { "Compacting" } else { "Compacted" };
            let trimmed = clean_label.trim();
            let target = if running {
                trimmed
                    .strip_prefix("Compacting ")
                    .or_else(|| trimmed.strip_prefix("compacting "))
                    .unwrap_or(trimmed)
                    .trim()
            } else if trimmed.eq_ignore_ascii_case("context compacted")
                || trimmed.eq_ignore_ascii_case("compacted")
            {
                "context"
            } else {
                trimmed
                    .strip_prefix("Compacted ")
                    .or_else(|| trimmed.strip_prefix("Context compacted: "))
                    .or_else(|| trimmed.strip_prefix("Context compacted "))
                    .unwrap_or(trimmed)
                    .trim()
            };
            let target = if target.is_empty() || target.eq_ignore_ascii_case(verb) {
                "context".to_string()
            } else {
                target.to_string()
            };
            (verb, target)
        }
        "error" => ("Error", clean_label),
        crate::team::tools::TEAM_ACTION => {
            let (verb, target) = clean_label
                .split_once(' ')
                .unwrap_or(("Team", &clean_label));
            let verbs = [
                "Delegated",
                "Told",
                "Steered",
                "Asked",
                "Answered",
                "Waited",
                "Looked",
            ];
            let verb = verbs.into_iter().find(|v| *v == verb).unwrap_or("Team");
            (verb, truncate_display(target, 72))
        }
        _ => (if running { "Running" } else { "Used" }, clean_label),
    }
}

enum CompactWorkItem<'a> {
    Thought {
        text: String,
        summary: String,
        live: bool,
    },
    Tool(&'a ToolItemState),
}

enum CompactWorkChunk<'a> {
    Work {
        batch_idx: usize,
        items: Vec<CompactWorkItem<'a>>,
    },
    Steer {
        text: &'a str,
        attachments: &'a [Attachment],
        status: &'a str,
    },
    Assistant {
        item_id: &'a str,
        text: &'a str,
    },
}

#[allow(clippy::too_many_arguments)]
fn render_assistant_message_block(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    media_anchors: &mut Vec<LogicalMediaAnchor>,
    turn: &TurnState,
    item_id: &str,
    reply: &str,
    keeps_markdown: bool,
    app: &AppState,
    width: u16,
    kitty: &mut KittyMediaManager,
) {
    if reply.trim().is_empty() {
        return;
    }
    let t = &app.theme;
    let vp_h = app.timeline_viewport_height.max(24);
    let cache_id = format!("{}:{item_id}", turn.id);
    let md_lines =
        cached_render_markdown(&cache_id, reply, width.saturating_sub(2), t, keeps_markdown);
    let mut active_syw: Option<(u32, u16)> = None;
    let mut last_auto_ctrl_slot: Option<u32> = None;
    let mut shown_original: Option<u32> = None;
    for ml in md_lines.iter() {
        let plain: String = ml.line.spans.iter().map(|s| s.content.as_ref()).collect();
        let marker = parse_syw_marker(&plain);
        let marked = marker.as_ref().map(SywMarker::slot_id);
        let original = marked.and_then(|id| original_of_lost_slot(turn, id, kitty));
        if let Some(marker) = marker.filter(|_| original.is_none()) {
            match marker {
                SywMarker::Slot { slot_id } => {
                    if let Some((prev_id, count)) = active_syw.take() {
                        push_syw_block(
                            lines,
                            hit_rows,
                            media_anchors,
                            prev_id,
                            count,
                            width,
                            vp_h,
                            t,
                            kitty,
                        );
                        push_syw_ctrl(lines, hit_rows, prev_id, width, t, kitty);
                    }
                    push_syw_block(
                        lines,
                        hit_rows,
                        media_anchors,
                        slot_id,
                        1,
                        width,
                        vp_h,
                        t,
                        kitty,
                    );
                    push_syw_ctrl(lines, hit_rows, slot_id, width, t, kitty);
                    last_auto_ctrl_slot = Some(slot_id);
                }
                SywMarker::Row { slot_id, .. } => {
                    last_auto_ctrl_slot = None;
                    match active_syw {
                        Some((sid, count)) if sid == slot_id => active_syw = Some((sid, count + 1)),
                        Some((prev_id, count)) => {
                            push_syw_block(
                                lines,
                                hit_rows,
                                media_anchors,
                                prev_id,
                                count,
                                width,
                                vp_h,
                                t,
                                kitty,
                            );
                            push_syw_ctrl(lines, hit_rows, prev_id, width, t, kitty);
                            active_syw = Some((slot_id, 1));
                        }
                        None => active_syw = Some((slot_id, 1)),
                    }
                }
                SywMarker::Ctrl { slot_id } => {
                    if let Some((prev_id, count)) = active_syw.take() {
                        push_syw_block(
                            lines,
                            hit_rows,
                            media_anchors,
                            prev_id,
                            count,
                            width,
                            vp_h,
                            t,
                            kitty,
                        );
                        if prev_id != slot_id {
                            push_syw_ctrl(lines, hit_rows, prev_id, width, t, kitty);
                        }
                        push_syw_ctrl(lines, hit_rows, slot_id, width, t, kitty);
                        last_auto_ctrl_slot = Some(slot_id);
                    } else if last_auto_ctrl_slot != Some(slot_id) {
                        push_syw_ctrl(lines, hit_rows, slot_id, width, t, kitty);
                        last_auto_ctrl_slot = Some(slot_id);
                    }
                }
            }
            continue;
        }
        if let Some((prev_id, count)) = active_syw.take() {
            push_syw_block(
                lines,
                hit_rows,
                media_anchors,
                prev_id,
                count,
                width,
                vp_h,
                t,
                kitty,
            );
            push_syw_ctrl(lines, hit_rows, prev_id, width, t, kitty);
            last_auto_ctrl_slot = Some(prev_id);
        }
        if !plain.trim().is_empty() {
            last_auto_ctrl_slot = None;
        }
        if let Some(path) = original {
            // An old answer has one marker for each row of the picture.
            if shown_original != marked {
                shown_original = marked;
                let alt = path.rsplit('/').next().unwrap_or_default();
                push_image_block(
                    lines,
                    hit_rows,
                    media_anchors,
                    alt,
                    &path,
                    2,
                    width,
                    vp_h,
                    turn,
                    app,
                    kitty,
                );
            }
        } else if let Some(mermaid_src) = parse_mermaid_marker(&plain) {
            match kitty.render_mermaid_lines(&mermaid_src) {
                MermaidRenderStatus::Ready(diagram) => {
                    push_mermaid_box(lines, None, &diagram, width, t);
                }
                MermaidRenderStatus::Loading => {
                    push_wrapped(
                        lines,
                        Line::from(Span::styled(
                            "  ┌─ mermaid (rendering…) ",
                            Style::default().fg(t.muted),
                        )),
                        width,
                    );
                    for cl in highlight_code_lines_with_theme(&mermaid_src, "mermaid", t) {
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(cl.spans);
                        push_wrapped(lines, Line::from(spans), width);
                    }
                    push_wrapped(
                        lines,
                        Line::from(Span::styled("  └─", Style::default().fg(t.muted))),
                        width,
                    );
                }
                MermaidRenderStatus::Unsupported => {
                    push_wrapped(
                        lines,
                        Line::from(Span::styled("  ┌─ mermaid ", Style::default().fg(t.muted))),
                        width,
                    );
                    for cl in highlight_code_lines_with_theme(&mermaid_src, "mermaid", t) {
                        let mut spans = vec![Span::raw("  ")];
                        spans.extend(cl.spans);
                        push_wrapped(lines, Line::from(spans), width);
                    }
                    push_wrapped(
                        lines,
                        Line::from(Span::styled("  └─", Style::default().fg(t.muted))),
                        width,
                    );
                }
            }
        } else if let Some((alt, path)) = parse_markdown_image(&plain) {
            push_image_block(
                lines,
                hit_rows,
                media_anchors,
                &alt,
                &path,
                2,
                width,
                vp_h,
                turn,
                app,
                kitty,
            );
        } else {
            push_wrapped_rich(
                lines,
                hit_rows,
                prefix_rich_line(vec![Span::raw("  ")], ml.clone()),
                width,
            );
        }
    }
    if let Some((prev_id, count)) = active_syw.take() {
        push_syw_block(
            lines,
            hit_rows,
            media_anchors,
            prev_id,
            count,
            width,
            vp_h,
            t,
            kitty,
        );
        push_syw_ctrl(lines, hit_rows, prev_id, width, t, kitty);
    }
}

fn render_attachments_list(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    media_anchors: &mut Vec<LogicalMediaAnchor>,
    attachments: &[Attachment],
    app: &AppState,
    width: u16,
    kitty: &mut KittyMediaManager,
) {
    let t = &app.theme;
    let max_meta_w = (width as usize).saturating_sub(10).max(8);
    for att in attachments {
        let size_s = format_bytes(att.size_bytes);
        if att.kind == AttachmentKind::Image {
            let dims = att
                .dimensions
                .or_else(|| kitty.cached_dimensions(&att.stored_path));
            if let Some((iw, ih)) = dims.filter(|_| kitty.enabled) {
                let (cols, rows) = fit_image_cells(iw, ih, width.saturating_sub(4).clamp(6, 24), 6);
                let start_line = lines.len();
                media_anchors.push(LogicalMediaAnchor {
                    line_start: start_line,
                    cols,
                    rows,
                    col_offset: 2,
                    kind: VisibleMediaKind::ImageFile {
                        path: att.stored_path.clone(),
                    },
                });
                for _ in 0..rows {
                    lines.push(Line::from(""));
                }
                push_wrapped(
                    lines,
                    Line::from(vec![
                        Span::styled(
                            format!(
                                "  [IMG] {} · {iw}×{ih} · {size_s}  ",
                                truncate_display(&one_line(&att.name), max_meta_w)
                            ),
                            Style::default().fg(t.muted),
                        ),
                        Span::styled(
                            "open",
                            Style::default()
                                .fg(t.accent)
                                .add_modifier(Modifier::UNDERLINED),
                        ),
                    ]),
                    width,
                );
                for row in start_line..lines.len() {
                    hit_rows.push((
                        row,
                        None,
                        TimelineHit::OpenAttachment(att.stored_path.clone()),
                    ));
                }
            } else if let Some(grid) = kitty.cached_halfblock_thumb(&att.stored_path, 6, 3) {
                let dim_txt = dims
                    .map(|(w, h)| format!("{w}×{h}"))
                    .unwrap_or_else(|| "Image".into());
                let meta = [
                    (
                        Span::styled(
                            truncate_display(&one_line(&att.name), max_meta_w),
                            Style::default()
                                .fg(t.fg_bright)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(""),
                    ),
                    (
                        Span::styled(dim_txt, Style::default().fg(t.muted)),
                        Span::raw(""),
                    ),
                    (
                        Span::styled(format!("{size_s} · "), Style::default().fg(t.muted)),
                        Span::styled(
                            "open",
                            Style::default()
                                .fg(t.accent)
                                .add_modifier(Modifier::UNDERLINED),
                        ),
                    ),
                ];
                for (ri, row_px) in grid.iter().enumerate() {
                    hit_rows.push((
                        lines.len(),
                        None,
                        TimelineHit::OpenAttachment(att.stored_path.clone()),
                    ));
                    let mut spans = vec![Span::raw("  ")];
                    for &(top, bot) in row_px {
                        spans.push(Span::styled(
                            "▀",
                            Style::default()
                                .fg(ratatui::style::Color::Rgb(top[0], top[1], top[2]))
                                .bg(ratatui::style::Color::Rgb(bot[0], bot[1], bot[2])),
                        ));
                    }
                    spans.push(Span::raw(" "));
                    let (m0, m1) = meta[ri].clone();
                    spans.push(m0);
                    if !m1.content.is_empty() {
                        spans.push(m1);
                    }
                    lines.push(Line::from(spans));
                }
            } else {
                let start_row = lines.len();
                push_wrapped(
                    lines,
                    Line::from(vec![
                        Span::styled(
                            "  [IMG] ",
                            Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("{} · {size_s}  ", truncate_display(&att.name, max_meta_w)),
                            Style::default().fg(t.fg_soft),
                        ),
                        Span::styled(
                            "open",
                            Style::default()
                                .fg(t.accent)
                                .add_modifier(Modifier::UNDERLINED),
                        ),
                    ]),
                    width,
                );
                for row in start_row..lines.len() {
                    hit_rows.push((
                        row,
                        None,
                        TimelineHit::OpenAttachment(att.stored_path.clone()),
                    ));
                }
            }
        } else {
            let (tag, badge_color) = file_badge_tag_and_color(att, t);
            let extra = att
                .line_count
                .map(|ln| format!(" · {ln} lines"))
                .unwrap_or_default();
            let start_row = lines.len();
            push_wrapped(
                lines,
                Line::from(vec![
                    Span::styled(
                        format!("  [{tag}] "),
                        Style::default()
                            .fg(badge_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            "{} · {size_s}{extra}  ",
                            truncate_display(&att.name, max_meta_w)
                        ),
                        Style::default().fg(t.fg_soft),
                    ),
                    Span::styled(
                        "open",
                        Style::default()
                            .fg(t.accent)
                            .add_modifier(Modifier::UNDERLINED),
                    ),
                ]),
                width,
            );
            for row in start_row..lines.len() {
                hit_rows.push((
                    row,
                    None,
                    TimelineHit::OpenAttachment(att.stored_path.clone()),
                ));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_steer_block(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    media_anchors: &mut Vec<LogicalMediaAnchor>,
    text: &str,
    attachments: &[Attachment],
    status: &str,
    app: &AppState,
    width: u16,
    kitty: &mut KittyMediaManager,
) {
    let t = &app.theme;
    let (badge_txt, badge_color) = match status {
        "sending" => ("  steering…", t.yellow),
        "pending" => ("  steered · queued", t.cyan),
        _ => ("  steered", t.muted),
    };
    let clean = sanitize_terminal_text(text);
    let text_lines: Vec<&str> = clean.lines().collect();
    if !text_lines.is_empty() {
        for (i, pline) in text_lines.iter().enumerate() {
            let prefix = if i == 0 { "› " } else { "  " };
            let mut spans = vec![
                Span::styled(
                    prefix.to_string(),
                    Style::default().fg(t.orange).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    (*pline).to_string(),
                    Style::default()
                        .fg(t.selection_fg)
                        .bg(t.selection_bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if i == 0 {
                spans.push(Span::styled(
                    badge_txt.to_string(),
                    Style::default()
                        .fg(badge_color)
                        .add_modifier(Modifier::ITALIC),
                ));
            }
            push_wrapped(lines, Line::from(spans), width);
        }
    } else if !attachments.is_empty() {
        let n = attachments.len();
        push_wrapped(
            lines,
            Line::from(vec![
                Span::styled(
                    format!("› Attached {n} item{}", if n == 1 { "" } else { "s" }),
                    Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
                ),
                Span::styled(
                    badge_txt.to_string(),
                    Style::default()
                        .fg(badge_color)
                        .add_modifier(Modifier::ITALIC),
                ),
            ]),
            width,
        );
    }
    if !attachments.is_empty() {
        render_attachments_list(
            lines,
            hit_rows,
            media_anchors,
            attachments,
            app,
            width,
            kitty,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_compact_work_items_chunk(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    media_anchors: &mut Vec<LogicalMediaAnchor>,
    t_idx: usize,
    batch_idx: usize,
    use_batch_hit: bool,
    is_last_chunk: bool,
    turn: &TurnState,
    app: &AppState,
    width: u16,
    kitty: &mut KittyMediaManager,
    work_folded: bool,
    timeline_items: Vec<CompactWorkItem<'_>>,
) {
    let t = &app.theme;
    let group_hit = if use_batch_hit {
        TimelineHit::ToolBatch {
            turn_idx: t_idx,
            batch_idx,
        }
    } else {
        TimelineHit::ToolGroup(t_idx)
    };
    let thought_hit = if use_batch_hit {
        group_hit.clone()
    } else {
        TimelineHit::Thought(t_idx)
    };
    if !work_folded {
        let all_tools: Vec<&ToolItemState> = timeline_items
            .iter()
            .filter_map(|item| match item {
                CompactWorkItem::Tool(tl) => Some(*tl),
                CompactWorkItem::Thought { .. } => None,
            })
            .collect();
        let thought_n = timeline_items.len() - all_tools.len();
        let summary = summarize_work_items_compact(&all_tools, thought_n);
        let chunk_live =
            !turn.completed && (all_tools.iter().any(|tl| tl.status == "running") || is_last_chunk);
        let verb = if chunk_live { "Working" } else { "Worked" };
        let n = timeline_items.len();
        let hdr_start = lines.len();
        if all_tools.is_empty() && thought_n == 1 {
            if let Some(CompactWorkItem::Thought { text, live, .. }) = timeline_items.first() {
                push_wrapped(
                    lines,
                    Line::from(Span::styled(
                        if *live {
                            "  ▾ Thinking"
                        } else {
                            "  ▾ Thought"
                        },
                        Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
                    )),
                    width,
                );
                for row in hdr_start..lines.len() {
                    hit_rows.push((row, None, thought_hit.clone()));
                }
                let text_style = Style::default().fg(t.muted).add_modifier(Modifier::ITALIC);
                for rl in text.lines() {
                    let rail = Span::styled("  │ ", Style::default().fg(t.border));
                    let text = Span::styled(rl.to_string(), text_style);
                    push_wrapped(lines, Line::from(vec![rail, text]), width);
                }
            }
        } else {
            push_wrapped(
                lines,
                Line::from(vec![
                    Span::styled("  ▾ ", Style::default().fg(t.orange)),
                    Span::styled(
                        verb,
                        Style::default().fg(t.fg_soft).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" · {summary}"), Style::default().fg(t.muted)),
                    Span::styled(
                        format!("  ({n} step{})", if n == 1 { "" } else { "s" }),
                        Style::default().fg(t.muted),
                    ),
                ]),
                width,
            );
            for row in hdr_start..lines.len() {
                hit_rows.push((row, None, group_hit.clone()));
            }

            for (idx, item) in timeline_items.into_iter().enumerate() {
                let is_last = idx + 1 == n;
                match item {
                    CompactWorkItem::Thought { text, live, .. } => {
                        render_thought_timeline_row(lines, &text, live, app, width, is_last);
                    }
                    CompactWorkItem::Tool(tool) => {
                        let expanded_by_user = app.expanded_tools.contains(&tool.id);
                        render_tool_item_row(
                            lines,
                            hit_rows,
                            media_anchors,
                            t_idx,
                            tool,
                            app,
                            turn,
                            width,
                            kitty,
                            is_last,
                            expanded_by_user,
                            false,
                        );
                    }
                }
            }
        }
    } else {
        let total = timeline_items.len();
        let visible_limit =
            crate::state::settings::clamp_visible_work_items(app.settings.visible_work_items);
        let tail_start = total.saturating_sub(visible_limit);
        let mut hidden_indices: Vec<usize> = Vec::new();
        let mut visible_indices: Vec<usize> = Vec::new();
        for (i, item) in timeline_items.iter().enumerate() {
            let pinned = matches!(
                item,
                CompactWorkItem::Tool(tl)
                    if tl.status == "running" || app.expanded_tools.contains(&tl.id)
            );
            if i >= tail_start || pinned {
                visible_indices.push(i);
            } else {
                hidden_indices.push(i);
            }
        }

        if !hidden_indices.is_empty() {
            let mut hidden_tools: Vec<&ToolItemState> = Vec::new();
            let mut hidden_thoughts = 0usize;
            let mut hidden_failed = 0usize;
            for &i in &hidden_indices {
                match &timeline_items[i] {
                    CompactWorkItem::Tool(tl) => {
                        if tl.status == "failed" {
                            hidden_failed += 1;
                        }
                        hidden_tools.push(*tl);
                    }
                    CompactWorkItem::Thought { .. } => {
                        hidden_thoughts += 1;
                    }
                }
            }
            let hidden_summary = summarize_work_items_compact(&hidden_tools, hidden_thoughts);
            render_collapsed_work_header(
                lines,
                hit_rows,
                group_hit.clone(),
                hidden_indices.len(),
                &hidden_summary,
                hidden_failed,
                width,
                t,
            );
        }

        let vis_count = visible_indices.len();
        for (vi, idx) in visible_indices.into_iter().enumerate() {
            let is_last = vi + 1 == vis_count;
            match &timeline_items[idx] {
                CompactWorkItem::Thought {
                    text,
                    summary,
                    live,
                } => {
                    render_compact_thought_timeline_row(
                        lines,
                        hit_rows,
                        thought_hit.clone(),
                        text,
                        summary,
                        *live,
                        app,
                        width,
                        is_last,
                    );
                }
                CompactWorkItem::Tool(tool) => {
                    render_tool_item_row(
                        lines,
                        hit_rows,
                        media_anchors,
                        t_idx,
                        tool,
                        app,
                        turn,
                        width,
                        kitty,
                        is_last,
                        app.expanded_tools.contains(&tool.id),
                        true,
                    );
                }
            }
        }
    }
}

fn collect_compact_work_chunks(turn: &TurnState) -> Vec<CompactWorkChunk<'_>> {
    let mut chunks: Vec<CompactWorkChunk<'_>> = Vec::new();
    let mut current: Vec<CompactWorkItem<'_>> = Vec::new();
    let mut next_batch_idx = 0usize;

    if !turn.work_timeline.is_empty() {
        let mut seen_tools: HashSet<&str> = HashSet::new();
        let mut seen_assistants: HashSet<&str> = HashSet::new();
        let has_timeline_thought = turn
            .work_timeline
            .iter()
            .any(|e| matches!(e, WorkTimelineEntry::Thought { .. }));
        if !has_timeline_thought {
            if let Some(thought) = turn.all_thoughts_text() {
                let is_live = !turn.completed
                    && turn.tools.iter().all(|tl| tl.status != "running")
                    && turn.assistant_items.is_empty();
                current.push(CompactWorkItem::Thought {
                    text: sanitize_terminal_text(&thought),
                    summary: sanitize_terminal_text(&turn.reasoning_summary),
                    live: is_live,
                });
            }
        }
        for entry in &turn.work_timeline {
            match entry {
                WorkTimelineEntry::Thought {
                    text,
                    summary,
                    completed,
                    ..
                } => {
                    let raw = if !text.trim().is_empty() {
                        text.as_str()
                    } else {
                        summary.as_str()
                    };
                    if !raw.trim().is_empty() {
                        current.push(CompactWorkItem::Thought {
                            text: sanitize_terminal_text(raw),
                            summary: sanitize_terminal_text(summary),
                            live: !*completed && !turn.completed,
                        });
                    }
                }
                WorkTimelineEntry::Tool { tool_id, .. } => {
                    if let Some(tool) = turn.tools.iter().find(|tl| tl.id == *tool_id) {
                        if seen_tools.insert(tool.id.as_str()) {
                            current.push(CompactWorkItem::Tool(tool));
                        }
                    }
                }
                WorkTimelineEntry::Steer {
                    text,
                    attachments,
                    status,
                    ..
                } => {
                    if !text.trim().is_empty() || !attachments.is_empty() {
                        if !current.is_empty() {
                            let batch_idx = next_batch_idx;
                            next_batch_idx += 1;
                            chunks.push(CompactWorkChunk::Work {
                                batch_idx,
                                items: std::mem::take(&mut current),
                            });
                        }
                        chunks.push(CompactWorkChunk::Steer {
                            text: text.as_str(),
                            attachments: attachments.as_slice(),
                            status: status.as_str(),
                        });
                    }
                }
                WorkTimelineEntry::Assistant { item_id, .. } => {
                    if let Some((id, text)) =
                        turn.assistant_items.iter().find(|(id, _)| id == item_id)
                    {
                        if !text.trim().is_empty() && seen_assistants.insert(id.as_str()) {
                            if !current.is_empty() {
                                let batch_idx = next_batch_idx;
                                next_batch_idx += 1;
                                chunks.push(CompactWorkChunk::Work {
                                    batch_idx,
                                    items: std::mem::take(&mut current),
                                });
                            }
                            chunks.push(CompactWorkChunk::Assistant {
                                item_id: id.as_str(),
                                text: text.as_str(),
                            });
                        }
                    }
                }
            }
        }
        for tool in &turn.tools {
            if seen_tools.insert(tool.id.as_str()) {
                current.push(CompactWorkItem::Tool(tool));
            }
        }
        if !current.is_empty() {
            let batch_idx = next_batch_idx;
            chunks.push(CompactWorkChunk::Work {
                batch_idx,
                items: std::mem::take(&mut current),
            });
        }
        for (id, text) in &turn.assistant_items {
            if !text.trim().is_empty() && seen_assistants.insert(id.as_str()) {
                chunks.push(CompactWorkChunk::Assistant {
                    item_id: id.as_str(),
                    text: text.as_str(),
                });
            }
        }
    } else {
        if let Some(thought) = turn.all_thoughts_text() {
            let is_live = !turn.completed
                && turn.tools.iter().all(|tl| tl.status != "running")
                && turn.assistant_items.is_empty();
            current.push(CompactWorkItem::Thought {
                text: sanitize_terminal_text(&thought),
                summary: sanitize_terminal_text(&turn.reasoning_summary),
                live: is_live,
            });
        }
        for tool in &turn.tools {
            current.push(CompactWorkItem::Tool(tool));
        }
        if !current.is_empty() {
            chunks.push(CompactWorkChunk::Work {
                batch_idx: 0,
                items: current,
            });
        }
        for (id, text) in &turn.assistant_items {
            if !text.trim().is_empty() {
                chunks.push(CompactWorkChunk::Assistant {
                    item_id: id.as_str(),
                    text: text.as_str(),
                });
            }
        }
    }

    let chunk_len = chunks.len();
    for (ci, chunk) in chunks.iter_mut().enumerate() {
        let is_last_chunk = ci + 1 == chunk_len;
        if let CompactWorkChunk::Work { items, .. } = chunk {
            let len = items.len();
            for (i, item) in items.iter_mut().enumerate() {
                if !is_last_chunk || i + 1 < len {
                    if let CompactWorkItem::Thought { live, .. } = item {
                        *live = false;
                    }
                }
            }
        }
    }
    chunks
}

fn summarize_tools_compact(tools: &[&ToolItemState]) -> String {
    summarize_work_items_compact(tools, 0)
}

fn summarize_work_items_compact(tools: &[&ToolItemState], thought_count: usize) -> String {
    let mut read_n = 0usize;
    let mut edit_n = 0usize;
    let mut del_n = 0usize;
    let mut run_n = 0usize;
    let mut search_n = 0usize;
    let mut web_n = 0usize;
    let mut compact_n = 0usize;
    let mut other_n = 0usize;
    for tool in tools {
        match tool.action_kind.as_str() {
            "read" => read_n += 1,
            "edit" => edit_n += 1,
            "delete" => del_n += 1,
            "command" => run_n += 1,
            "search" => search_n += 1,
            "web" => web_n += 1,
            "compaction" => compact_n += 1,
            _ => other_n += 1,
        }
    }
    let mut parts = Vec::new();
    if read_n > 0 {
        parts.push(format!("Read {read_n}"));
    }
    if edit_n > 0 {
        parts.push(format!("Edited {edit_n}"));
    }
    if del_n > 0 {
        parts.push(format!("Deleted {del_n}"));
    }
    if run_n > 0 {
        parts.push(format!("Ran {run_n}"));
    }
    if search_n > 0 {
        parts.push(format!("Searched {search_n}"));
    }
    if web_n > 0 {
        parts.push(format!("Web {web_n}"));
    }
    if compact_n > 0 {
        parts.push(format!("Compacted {compact_n}"));
    }
    if other_n > 0 {
        parts.push(format!("Used {other_n}"));
    }
    if thought_count > 0 {
        parts.push(format!(
            "{thought_count} thought{}",
            if thought_count == 1 { "" } else { "s" }
        ));
    }
    if parts.is_empty() {
        format!("{} step(s)", tools.len() + thought_count)
    } else {
        parts.join(" · ")
    }
}

#[allow(clippy::too_many_arguments)]
fn render_collapsed_work_header(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    hit: TimelineHit,
    hidden_n: usize,
    hidden_summary: &str,
    hidden_failed_n: usize,
    width: u16,
    t: &Theme,
) {
    let hdr_start = lines.len();
    let mut hdr = vec![
        Span::styled(
            "  ▸ ",
            Style::default().fg(if hidden_failed_n > 0 { t.red } else { t.muted }),
        ),
        Span::styled(
            format!(
                "… {hidden_n} earlier step{}",
                if hidden_n == 1 { "" } else { "s" }
            ),
            Style::default().fg(t.fg_soft),
        ),
        Span::styled(format!(" · {hidden_summary}"), Style::default().fg(t.muted)),
    ];
    if hidden_failed_n > 0 {
        hdr.push(Span::styled(
            format!(" · {hidden_failed_n} failed"),
            Style::default().fg(t.red).add_modifier(Modifier::BOLD),
        ));
    }
    if width >= 56 {
        hdr.push(Span::styled(
            "  (click to expand)",
            Style::default().fg(t.muted),
        ));
    }
    push_wrapped(lines, Line::from(hdr), width);
    for row in hdr_start..lines.len() {
        hit_rows.push((row, None, hit.clone()));
    }
}

fn render_inline_thought_block(
    lines: &mut Vec<Line<'static>>,
    clean_text: &str,
    live: bool,
    app: &AppState,
    width: u16,
) {
    let t = &app.theme;
    let raw_lines: Vec<&str> = clean_text.lines().collect();
    let first_non_empty = raw_lines.iter().position(|l| !l.trim().is_empty());
    let last_non_empty = raw_lines.iter().rposition(|l| !l.trim().is_empty());
    let (Some(start), Some(end)) = (first_non_empty, last_non_empty) else {
        return;
    };
    let slice = &raw_lines[start..=end];
    let icon = if live { app.spinner_glyph() } else { "◇" };
    let icon_style = if live {
        Style::default().fg(t.magenta).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.muted)
    };
    let hdr_label = if live { "Thinking" } else { "Thought" };
    let hdr_style = if live {
        Style::default()
            .fg(t.magenta)
            .add_modifier(Modifier::ITALIC)
    } else {
        Style::default().fg(t.muted).add_modifier(Modifier::ITALIC)
    };
    let text_style = Style::default().fg(t.muted).add_modifier(Modifier::ITALIC);

    if slice.len() == 1 {
        let single = slice[0].trim();
        let prefix_w = 2 + icon.width() + 1 + hdr_label.width() + 2;
        if prefix_w + single.width() <= width.max(1) as usize {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(format!("{icon} "), icon_style),
                Span::styled(format!("{hdr_label}: "), hdr_style),
                Span::styled(single.to_string(), text_style),
            ]));
            return;
        }
    }

    push_wrapped(
        lines,
        Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("{icon} "), icon_style),
            Span::styled(hdr_label, hdr_style),
        ]),
        width,
    );
    for rl in slice {
        let rail = Span::styled("  │ ", Style::default().fg(t.border));
        let text = Span::styled(rl.trim_end().to_string(), text_style);
        push_wrapped(lines, Line::from(vec![rail, text]), width);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tool_batch(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    media_anchors: &mut Vec<LogicalMediaAnchor>,
    t_idx: usize,
    batch_idx: usize,
    batch_tools: &[&ToolItemState],
    is_last_segment: bool,
    app: &AppState,
    turn: &TurnState,
    width: u16,
    kitty: &mut KittyMediaManager,
) {
    if batch_tools.is_empty() {
        return;
    }
    let t = &app.theme;
    let batch_folded = turn.is_batch_folded(batch_idx, app.global_collapsed);
    let batch_live =
        !turn.completed && (batch_tools.iter().any(|tl| tl.status == "running") || is_last_segment);
    let hit = TimelineHit::ToolBatch {
        turn_idx: t_idx,
        batch_idx,
    };

    if !batch_folded {
        let summary = summarize_tools_compact(batch_tools);
        let verb = if batch_live { "Working" } else { "Worked" };
        let n = batch_tools.len();
        let hdr_start = lines.len();
        push_wrapped(
            lines,
            Line::from(vec![
                Span::styled("  ▾ ", Style::default().fg(t.orange)),
                Span::styled(
                    verb,
                    Style::default().fg(t.fg_soft).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!(" · {summary}"), Style::default().fg(t.muted)),
                Span::styled(
                    format!("  ({n} step{})", if n == 1 { "" } else { "s" }),
                    Style::default().fg(t.muted),
                ),
            ]),
            width,
        );
        for row in hdr_start..lines.len() {
            hit_rows.push((row, None, hit.clone()));
        }
        for (idx, tool) in batch_tools.iter().enumerate() {
            let is_last = idx + 1 == n;
            let expanded_by_user = app.expanded_tools.contains(&tool.id);
            render_tool_item_row(
                lines,
                hit_rows,
                media_anchors,
                t_idx,
                tool,
                app,
                turn,
                width,
                kitty,
                is_last,
                expanded_by_user,
                false,
            );
        }
    } else {
        let total = batch_tools.len();
        let visible_limit =
            crate::state::settings::clamp_visible_work_items(app.settings.visible_work_items);
        let tail_start = total.saturating_sub(visible_limit);
        let mut hidden_indices: Vec<usize> = Vec::new();
        let mut visible_indices: Vec<usize> = Vec::new();
        for (i, tool) in batch_tools.iter().enumerate() {
            let pinned = tool.status == "running" || app.expanded_tools.contains(&tool.id);
            if i >= tail_start || pinned {
                visible_indices.push(i);
            } else {
                hidden_indices.push(i);
            }
        }

        if !hidden_indices.is_empty() {
            let hidden_refs: Vec<&ToolItemState> =
                hidden_indices.iter().map(|&i| batch_tools[i]).collect();
            let hidden_summary = summarize_tools_compact(&hidden_refs);
            let hidden_failed_n = hidden_refs
                .iter()
                .filter(|tl| tl.status == "failed")
                .count();
            render_collapsed_work_header(
                lines,
                hit_rows,
                hit,
                hidden_refs.len(),
                &hidden_summary,
                hidden_failed_n,
                width,
                t,
            );
        }

        let vis_count = visible_indices.len();
        for (vi, tool_idx) in visible_indices.into_iter().enumerate() {
            let is_last = vi + 1 == vis_count;
            let tool = batch_tools[tool_idx];
            render_tool_item_row(
                lines,
                hit_rows,
                media_anchors,
                t_idx,
                tool,
                app,
                turn,
                width,
                kitty,
                is_last,
                app.expanded_tools.contains(&tool.id),
                true,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_compact_thought_timeline_row(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    hit: TimelineHit,
    clean_text: &str,
    clean_summary: &str,
    live: bool,
    app: &AppState,
    width: u16,
    is_last: bool,
) {
    let non_empty_lines: Vec<&str> = clean_text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let sum = clean_summary.trim();
    let preview = if !sum.is_empty() {
        sum
    } else if live {
        match non_empty_lines.last() {
            Some(l) => *l,
            None => return,
        }
    } else {
        match non_empty_lines.first() {
            Some(l) => *l,
            None => return,
        }
    };
    let has_more =
        non_empty_lines.len() > 1 || (non_empty_lines.len() == 1 && non_empty_lines[0] != preview);

    let t = &app.theme;
    let branch = if is_last { "  └─ " } else { "  ├─ " };
    let icon = if live { app.spinner_glyph() } else { "◇" };
    let icon_style = if live {
        Style::default().fg(t.magenta).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.muted)
    };
    let hdr_label = if live { "Thinking" } else { "Thought" };
    let hdr_style = if live {
        Style::default()
            .fg(t.magenta)
            .add_modifier(Modifier::ITALIC)
    } else {
        Style::default().fg(t.muted).add_modifier(Modifier::ITALIC)
    };
    let text_style = Style::default().fg(t.muted).add_modifier(Modifier::ITALIC);

    let prefix_w = branch.width() + icon.width() + 1 + hdr_label.width() + 2;
    let max_text_w = (width as usize).saturating_sub(prefix_w).max(8);
    let mut shown = truncate_display(preview, max_text_w);
    if has_more && !shown.ends_with('…') {
        if shown.width() < max_text_w {
            shown.push('…');
        } else {
            shown = truncate_display(preview, max_text_w.saturating_sub(1).max(1));
            if !shown.ends_with('…') {
                shown.push('…');
            }
        }
    }

    hit_rows.push((lines.len(), None, hit));
    lines.push(Line::from(vec![
        Span::styled(branch, Style::default().fg(t.border)),
        Span::styled(format!("{icon} "), icon_style),
        Span::styled(format!("{hdr_label}: "), hdr_style),
        Span::styled(shown, text_style),
    ]));
}

fn render_thought_timeline_row(
    lines: &mut Vec<Line<'static>>,
    clean_text: &str,
    live: bool,
    app: &AppState,
    width: u16,
    is_last: bool,
) {
    let t = &app.theme;
    let branch = if is_last { "  └─ " } else { "  ├─ " };
    let body_rail = if is_last { "     " } else { "  │  " };
    let raw_lines: Vec<&str> = clean_text.lines().collect();
    let first_non_empty = raw_lines.iter().position(|l| !l.trim().is_empty());
    let last_non_empty = raw_lines.iter().rposition(|l| !l.trim().is_empty());
    let (Some(start), Some(end)) = (first_non_empty, last_non_empty) else {
        return;
    };
    let slice = &raw_lines[start..=end];
    let icon = if live { app.spinner_glyph() } else { "◇" };
    let icon_style = if live {
        Style::default().fg(t.magenta).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.muted)
    };
    let hdr_label = if live { "Thinking" } else { "Thought" };
    let hdr_style = if live {
        Style::default()
            .fg(t.magenta)
            .add_modifier(Modifier::ITALIC)
    } else {
        Style::default().fg(t.muted).add_modifier(Modifier::ITALIC)
    };
    let text_style = Style::default().fg(t.muted).add_modifier(Modifier::ITALIC);

    if slice.len() == 1 {
        let single = slice[0].trim();
        let prefix_w = branch.width() + icon.width() + 1 + hdr_label.width() + 2;
        if prefix_w + single.width() <= width.max(1) as usize {
            lines.push(Line::from(vec![
                Span::styled(branch, Style::default().fg(t.border)),
                Span::styled(format!("{icon} "), icon_style),
                Span::styled(format!("{hdr_label}: "), hdr_style),
                Span::styled(single.to_string(), text_style),
            ]));
            return;
        }
    }

    push_wrapped(
        lines,
        Line::from(vec![
            Span::styled(branch, Style::default().fg(t.border)),
            Span::styled(format!("{icon} "), icon_style),
            Span::styled(hdr_label, hdr_style),
        ]),
        width,
    );
    for rl in slice {
        let rail = Span::styled(format!("{body_rail}  "), Style::default().fg(t.border));
        let text = Span::styled(rl.trim_end().to_string(), text_style);
        push_wrapped(lines, Line::from(vec![rail, text]), width);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tool_item_row(
    lines: &mut Vec<Line<'static>>,
    hit_rows: &mut Vec<HitRowEntry>,
    media_anchors: &mut Vec<LogicalMediaAnchor>,
    t_idx: usize,
    tool: &ToolItemState,
    app: &AppState,
    turn: &TurnState,
    width: u16,
    kitty: &mut KittyMediaManager,
    is_last: bool,
    expanded_by_user: bool,
    compact_live: bool,
) {
    let t = &app.theme;
    let running = tool.status == "running";
    let failed = tool.status == "failed";
    let icon = if running {
        app.spinner_glyph()
    } else if failed {
        "✗"
    } else {
        "✓"
    };
    let icon_color = if running {
        activity_color(ActivityState::from_action_kind(&tool.action_kind), t)
    } else if failed {
        t.red
    } else {
        t.green
    };
    let branch = if is_last { "  └─ " } else { "  ├─ " };
    let body_rail = if is_last { "     " } else { "  │  " };
    let (verb, target) = format_tool_verb_target(tool);
    let max_target_w = (width as usize)
        .saturating_sub(branch.width() + verb.len() + 14)
        .max(10);
    let shown_target = truncate_display(&target, max_target_w);

    hit_rows.push((
        lines.len(),
        None,
        TimelineHit::Tool {
            turn_idx: t_idx,
            tool_id: tool.id.clone(),
        },
    ));
    let mut spans = vec![
        Span::styled(branch, Style::default().fg(t.border)),
        Span::styled(
            format!("{icon} "),
            Style::default()
                .fg(icon_color)
                .add_modifier(if running || failed {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled(
            verb,
            Style::default()
                .fg(if running {
                    t.fg_bright
                } else if failed {
                    t.red
                } else {
                    t.fg_soft
                })
                .add_modifier(if running {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
    ];
    if !shown_target.is_empty() {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            shown_target,
            Style::default().fg(if running { t.fg } else { t.muted }),
        ));
    }
    if let Some(code) = tool.exit_code {
        if code != 0 || expanded_by_user {
            spans.push(Span::styled(
                format!(" (exit {code})"),
                Style::default().fg(if code == 0 { t.muted } else { t.red }),
            ));
        }
    }
    push_wrapped(lines, Line::from(spans), width);

    let show_body = expanded_by_user || running || failed;
    if !show_body {
        return;
    }

    if expanded_by_user {
        if let Some(ref fp) = tool.file_path {
            hit_rows.push((lines.len(), None, TimelineHit::FileCitation(fp.clone())));
            push_wrapped(
                lines,
                Line::from(vec![
                    Span::styled(format!("{body_rail}  "), Style::default().fg(t.border)),
                    Span::styled(
                        format!("[open {}]", path_in(&one_line(fp), &app.cwd)),
                        Style::default()
                            .fg(t.accent)
                            .add_modifier(Modifier::UNDERLINED),
                    ),
                ]),
                width,
            );
        }
    }

    if !tool.live_output.is_empty() {
        let cap = if expanded_by_user {
            24
        } else if failed {
            4
        } else if compact_live {
            6
        } else {
            16
        };
        let clean = sanitize_terminal_output(&tool.live_output);
        let tail: Vec<&str> = clean
            .lines()
            .rev()
            .take(cap)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        for ol in tail {
            push_wrapped(
                lines,
                Line::from(vec![
                    Span::styled(body_rail, Style::default().fg(t.border)),
                    Span::styled(
                        format!("  {ol}"),
                        Style::default().fg(if failed { t.red } else { t.fg_soft }),
                    ),
                ]),
                width,
            );
        }
    } else if expanded_by_user && tool.expanded_diff.is_some() {
        let clean = sanitize_terminal_text(tool.expanded_diff.as_deref().unwrap_or(""));
        for dl in clean.lines().take(60) {
            let mut d = render_diff_line_in(dl, &app.cwd, t);
            d.spans.insert(
                0,
                Span::styled(format!("{body_rail}  "), Style::default().fg(t.border)),
            );
            push_wrapped(lines, d, width);
        }
    } else if let Some(ref out) = tool.expanded_output {
        if expanded_by_user || failed {
            let cap = if expanded_by_user { 40 } else { 4 };
            let clean = sanitize_terminal_output(out);
            for ol in clean.lines().take(cap) {
                push_wrapped(
                    lines,
                    Line::from(vec![
                        Span::styled(body_rail, Style::default().fg(t.border)),
                        Span::styled(
                            format!("  {ol}"),
                            Style::default().fg(if failed { t.red } else { t.fg_soft }),
                        ),
                    ]),
                    width,
                );
            }
        }
    } else if let Some(ref prev) = tool.detail_preview {
        if !prev.trim().is_empty() {
            push_wrapped(
                lines,
                Line::from(vec![
                    Span::styled(body_rail, Style::default().fg(t.border)),
                    Span::styled(
                        format!("  {}", one_line(prev)),
                        Style::default().fg(if failed { t.red } else { t.muted }),
                    ),
                ]),
                width,
            );
        }
    }

    if expanded_by_user {
        if let Some(ref img_path) = tool.viewed_image_path {
            let alt = img_path.rsplit('/').next().unwrap_or(img_path);
            let vp_h = app.timeline_viewport_height.max(24);
            push_image_block(
                lines,
                hit_rows,
                media_anchors,
                alt,
                img_path,
                7,
                width,
                vp_h,
                turn,
                app,
                kitty,
            );
        }
    }
}

pub fn line_plain_text(line: &Line<'_>) -> String {
    let mut out = String::new();
    for s in &line.spans {
        out.push_str(s.content.as_ref());
    }
    out
}

pub fn apply_selection_to_line(
    line: Line<'static>,
    start_col: usize,
    end_col: usize,
    sel_style: Style,
) -> Line<'static> {
    if start_col >= end_col {
        return line;
    }
    let total_w: usize = line.spans.iter().map(|s| s.content.as_ref().width()).sum();
    if total_w == 0 {
        if start_col == 0 && end_col == usize::MAX {
            return Line::from(Span::styled(" ", sel_style));
        }
        return line;
    }
    let mut out_spans: Vec<Span<'static>> = Vec::with_capacity(line.spans.len() + 2);
    let mut col = 0usize;
    for span in line.spans {
        let txt = span.content.as_ref();
        if txt.is_empty() {
            continue;
        }
        let mut seg_start = 0usize;
        let mut seg_sel: Option<bool> = None;
        for (idx, _, cw) in char_columns(txt) {
            let ch_sel = if cw == 0 {
                seg_sel.unwrap_or(col >= start_col && col < end_col)
            } else {
                col < end_col && col.saturating_add(cw) > start_col
            };
            if seg_sel.is_some() && seg_sel != Some(ch_sel) {
                let piece = txt[seg_start..idx].to_string();
                let style = if seg_sel == Some(true) {
                    span.style.patch(sel_style)
                } else {
                    span.style
                };
                out_spans.push(Span::styled(piece, style));
                seg_start = idx;
            }
            seg_sel = Some(ch_sel);
            col = col.saturating_add(cw);
        }
        if seg_start < txt.len() {
            let piece = txt[seg_start..].to_string();
            let style = if seg_sel == Some(true) {
                span.style.patch(sel_style)
            } else {
                span.style
            };
            out_spans.push(Span::styled(piece, style));
        }
    }
    Line::from(out_spans)
}

fn slice_display_cols(s: &str, start_col: usize, end_col: usize) -> &str {
    if start_col >= end_col || s.is_empty() {
        return "";
    }
    let mut col = 0usize;
    let mut byte_start: Option<usize> = None;
    let mut byte_end: usize = s.len();
    for (idx, _, cw) in char_columns(s) {
        let next_col = col.saturating_add(cw);
        if cw > 0 {
            if byte_start.is_none() && next_col > start_col {
                byte_start = Some(idx);
            }
            if col >= end_col {
                byte_end = idx;
                break;
            }
        } else if byte_start.is_none() && col >= start_col && col == 0 {
            byte_start = Some(idx);
        }
        col = next_col;
    }
    match byte_start {
        Some(bs) if bs <= byte_end => &s[bs..byte_end],
        _ => "",
    }
}

pub fn word_range_at_col(line: &str, target_col: usize) -> Option<(usize, usize)> {
    if line.is_empty() {
        return None;
    }
    let is_word =
        |c: char| c.is_alphanumeric() || c == '_' || c == '-' || c.width().unwrap_or(0) == 0;
    let mut chars: Vec<(usize, usize, char)> = Vec::new();
    let mut col = 0usize;
    for (_, ch, cw) in char_columns(line) {
        chars.push((col, col.saturating_add(cw), ch));
        col = col.saturating_add(cw);
    }
    let idx = chars
        .iter()
        .position(|&(s, e, _)| target_col >= s && target_col < e)
        .unwrap_or_else(|| chars.len().saturating_sub(1));
    let target_is_word = is_word(chars[idx].2);
    let target_is_ws = chars[idx].2.is_whitespace();
    let mut start = idx;
    while start > 0 {
        let ch = chars[start - 1].2;
        if is_word(ch) == target_is_word && ch.is_whitespace() == target_is_ws {
            start -= 1;
        } else {
            break;
        }
    }
    let mut end = idx;
    while end + 1 < chars.len() {
        let ch = chars[end + 1].2;
        if is_word(ch) == target_is_word && ch.is_whitespace() == target_is_ws {
            end += 1;
        } else {
            break;
        }
    }
    Some((chars[start].0, chars[end].1.max(chars[start].0 + 1)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StickyPrompts {
    pub top: Option<usize>,
    pub bottom: Option<usize>,
}

/// Determines which user prompts (if any) should stick to the top and bottom rows of the
/// timeline viewport while the user is scrolled up.
///
/// - Top sticky shows the nearest prompt strictly above `vp_start` (`start < vp_start`). The
///   moment `vp_start == start`, the natural prompt sits on row 0 and top sticky hides so it
///   moves naturally.
/// - Bottom sticky shows the nearest prompt strictly below `last_vis` (`start > last_vis`),
///   unless `last_vis` already displays part of a natural user prompt (`start <= last_vis < end`).
pub fn compute_sticky_prompts(
    prompt_ranges: &[(usize, usize)],
    vp_start: usize,
    vp_height: usize,
    scrolled_up: bool,
) -> StickyPrompts {
    if !scrolled_up || prompt_ranges.is_empty() || vp_height < 4 {
        return StickyPrompts {
            top: None,
            bottom: None,
        };
    }
    let last_vis = vp_start.saturating_add(vp_height - 1);

    let top = prompt_ranges
        .iter()
        .enumerate()
        .rfind(|(_, &(start, _))| start <= vp_start)
        .and_then(|(idx, &(start, _))| (start < vp_start).then_some(idx));

    let bottom_row_has_natural_prompt = prompt_ranges
        .iter()
        .any(|&(start, end)| start <= last_vis && last_vis < end.max(start + 1));

    let bottom = if bottom_row_has_natural_prompt {
        None
    } else {
        prompt_ranges
            .iter()
            .enumerate()
            .find(|(_, &(start, _))| start > last_vis)
            .map(|(idx, _)| idx)
    };

    StickyPrompts { top, bottom }
}

fn sticky_prompt_preview(turn: &TurnState) -> (String, bool) {
    let clean = sanitize_terminal_text(&turn.user_prompt);
    let collapsed = clean
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if !collapsed.is_empty() {
        return (collapsed, false);
    }
    if !turn.attachments.is_empty() {
        let n = turn.attachments.len();
        return (
            format!("Attached {n} item{}", if n == 1 { "" } else { "s" }),
            true,
        );
    }
    let reports = crate::team::report::heads(&turn.team_reports);
    if !reports.is_empty() {
        let who = reports.iter().map(|r| r.split(" · ").next().unwrap_or(r));
        return (who.collect::<Vec<_>>().join(", "), true);
    }
    ("(empty prompt)".to_string(), true)
}

fn build_sticky_prompt_line(
    turn_idx: usize,
    total_turns: usize,
    turn: &TurnState,
    is_top: bool,
    width: u16,
    theme: &Theme,
) -> Line<'static> {
    let w = width as usize;
    if w == 0 {
        return Line::from("");
    }
    let bar_bg = theme.surface;
    let bar_style = Style::default().bg(bar_bg);
    let arrow = if is_top { "↑ " } else { "↓ " };
    let arrow_w = arrow.width();
    if w <= arrow_w {
        return Line::from(Span::styled(
            if is_top { "↑" } else { "↓" },
            Style::default()
                .fg(theme.orange)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }

    let suffix = if w >= 28 && total_turns > 1 {
        format!(" {}/{} ", turn_idx + 1, total_turns)
    } else {
        String::new()
    };
    let suffix_w = suffix.width();
    let min_gap = if suffix_w > 0 { 1 } else { 0 };
    let avail = w.saturating_sub(arrow_w + suffix_w + min_gap);

    let (raw_preview, is_muted) = sticky_prompt_preview(turn);
    let shown = if avail == 0 {
        String::new()
    } else {
        truncate_display(&raw_preview, avail)
    };
    let shown_w = shown.width();
    let pad_w = w.saturating_sub(arrow_w + shown_w + suffix_w);

    let mut spans = Vec::with_capacity(4);
    spans.push(Span::styled(
        arrow,
        Style::default()
            .fg(theme.orange)
            .bg(bar_bg)
            .add_modifier(Modifier::BOLD),
    ));
    if !shown.is_empty() {
        let prompt_style = if is_muted {
            Style::default()
                .fg(theme.muted)
                .bg(bar_bg)
                .add_modifier(Modifier::ITALIC)
        } else {
            Style::default()
                .fg(theme.selection_fg)
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD)
        };
        spans.push(Span::styled(shown, prompt_style));
    }
    if pad_w > 0 {
        spans.push(Span::styled(" ".repeat(pad_w), bar_style));
    }
    if !suffix.is_empty() {
        spans.push(Span::styled(
            suffix,
            Style::default().fg(theme.muted).bg(bar_bg),
        ));
    }
    Line::from(spans)
}

/// Where a turn starts, and how many lines it has.
fn turn_place(app: &AppState, starts: &[usize], turn_idx: usize) -> Option<(usize, usize)> {
    let start = *starts.get(turn_idx)?;
    let end = starts.get(turn_idx + 1).copied();
    Some((start, end.unwrap_or(app.timeline_total_lines) - start))
}

fn anchor_at(app: &AppState, starts: &[usize], top: usize, width: u16) -> Option<TimelineAnchor> {
    let turn_idx = starts.partition_point(|start| *start <= top).max(1) - 1;
    let (start, turn_lines) = turn_place(app, starts, turn_idx)?;
    Some(TimelineAnchor {
        turn_id: app.turns.get(turn_idx)?.id.clone(),
        line: top as isize - start as isize,
        turn_lines,
        width,
        scroll_offset: app.scroll_offset,
    })
}

/// The first line on screen, if what was at the top is to stay there. `scroll_offset` counts from
/// the bottom, where an answer may have grown since, or the composer.
fn anchored_start(app: &AppState, starts: &[usize], width: u16) -> Option<usize> {
    let anchor = app.timeline_top.as_ref()?;
    let turn_idx = app.turns.iter().rposition(|t| t.id == anchor.turn_id)?;
    let (start, turn_lines) = turn_place(app, starts, turn_idx)?;
    let mut line = anchor.line;
    if anchor.width != width {
        line = line * turn_lines as isize / anchor.turn_lines.max(1) as isize;
    }
    let line = line.min(turn_lines as isize - 1);
    let scrolled_up = app.scroll_offset as isize - anchor.scroll_offset as isize;
    Some((start as isize + line - scrolled_up).max(0) as usize)
}

pub fn render_timeline(
    frame: &mut Frame,
    area: Rect,
    app: &mut AppState,
    kitty: &mut KittyMediaManager,
) -> (
    Vec<usize>,
    usize,
    usize,
    Vec<HitRowEntry>,
    Vec<VisibleMediaSlot>,
    TimelinePlainLines,
    Vec<HitRegion>,
) {
    // Beside the minimap a column stays free, or it reads as a part of the text.
    let content_width = area.width.saturating_sub(2);
    let height = area.height;
    app.timeline_viewport_height = height;

    let TimelineLayout {
        segments,
        prompt_ranges,
        total_lines: total_usize,
    } = layout_timeline(app, content_width, kitty);
    let prompt_indices: Vec<usize> = prompt_ranges.iter().map(|r| r.0).collect();

    app.timeline_total_lines = total_usize;
    let max_scroll = app.max_timeline_scroll();
    let find_query = (app.overlay == Overlay::Find)
        .then(|| app.overlay_query.trim().to_lowercase())
        .filter(|q| !q.is_empty());

    // When timeline Find is open, locate all rendered matches for minimap markers and resolve the
    // exact active match occurrence so we can highlight it distinctly and scroll right to it.
    let mut find_match_rows: Vec<usize> = Vec::new();
    let mut active_find_match: Option<(usize, usize, usize)> = None;
    if let Some(ref q) = find_query {
        let active_turn = app.find_matches.get(app.find_idx).map(|&(idx, _)| idx);
        let target_occ_in_turn = active_turn.map(|t_idx| {
            app.find_matches[..app.find_idx.min(app.find_matches.len())]
                .iter()
                .filter(|&&(idx, _)| idx == t_idx)
                .count()
        });
        let mut seen_in_active_turn = 0usize;
        let mut last_in_active_turn: Option<(usize, usize, usize)> = None;
        for seg in &segments {
            let is_active_turn = active_turn.is_some() && seg.turn_idx == active_turn;
            for (rel_idx, line) in seg.block.lines.iter().enumerate() {
                let plain = line_plain_text(line);
                let ranges = find_query_col_ranges(&plain, q);
                if ranges.is_empty() {
                    continue;
                }
                let doc_row = seg.start + rel_idx;
                find_match_rows.push(doc_row);
                if is_active_turn {
                    for (sc, ec) in ranges {
                        if Some(seen_in_active_turn) == target_occ_in_turn {
                            active_find_match = Some((doc_row, sc, ec));
                        }
                        last_in_active_turn = Some((doc_row, sc, ec));
                        seen_in_active_turn += 1;
                    }
                }
            }
        }
        if active_find_match.is_none() {
            active_find_match = last_in_active_turn;
        }
    }

    let from_bottom = max_scroll.saturating_sub(app.scroll_offset);
    let mut vp_start = match app.follow_tail {
        true => max_scroll,
        false => anchored_start(app, &prompt_indices, content_width)
            .unwrap_or(from_bottom)
            .min(max_scroll),
    };
    if app.find_scroll_pending {
        app.find_scroll_pending = false;
        if let Some((active_row, _, _)) = active_find_match {
            let vp_h = height as usize;
            let comfort_top = vp_start.saturating_add(1);
            let comfort_bot = vp_start.saturating_add(vp_h.saturating_sub(2));
            if active_row < comfort_top || active_row >= comfort_bot || app.follow_tail {
                vp_start = active_row.saturating_sub(vp_h / 3).min(max_scroll);
                app.follow_tail = false;
            }
        }
    }
    app.scroll_offset = max_scroll - vp_start;
    app.timeline_top = anchor_at(app, &prompt_indices, vp_start, content_width);
    let vp_end = (vp_start + height as usize).min(total_usize);
    let sel_range = app.timeline_selection_range();
    let sel_style = Style::default()
        .bg(app.theme.accent)
        .fg(app.theme.accent_fg);
    let find_match_style = app.theme.find_match_style();
    let find_active_style = app.theme.find_active_style();

    // Slice ONLY the visible viewport lines for Ratatui — O(viewport height), never O(total lines).
    let mut visible_lines: Vec<Line<'static>> = Vec::with_capacity(vp_end.saturating_sub(vp_start));
    let mut hit_rows: Vec<HitRowEntry> = Vec::new();
    let mut anchors: Vec<LogicalMediaAnchor> = Vec::new();

    // Plain-text window covers visible +/- 1 viewport margin (plus any active selection range).
    let margin = (height as usize).max(20);
    let mut plain_start = vp_start.saturating_sub(margin);
    let mut plain_end = (vp_end + margin).min(total_usize);
    if let Some(((r0, _), (r1, _))) = sel_range {
        plain_start = plain_start.min(r0);
        plain_end = plain_end.max(r1.saturating_add(1).min(total_usize));
    }
    let mut plain_buf: Vec<String> = Vec::with_capacity(plain_end.saturating_sub(plain_start));

    for seg in &segments {
        let seg_start = seg.start;
        let seg_end = seg_start + seg.block.lines.len();

        // Populate plain text only for rows inside [plain_start .. plain_end).
        if seg_end > plain_start && seg_start < plain_end {
            let lo = plain_start.max(seg_start) - seg_start;
            let hi = plain_end.min(seg_end) - seg_start;
            plain_buf.extend(seg.block.lines[lo..hi].iter().map(line_plain_text));
        }

        // Populate rendered lines, hit rows, and media anchors only for segments intersecting viewport.
        if seg_end <= vp_start || seg_start >= vp_end {
            continue;
        }
        let lo = vp_start.max(seg_start) - seg_start;
        let hi = vp_end.min(seg_end) - seg_start;
        for (rel_idx, line) in seg.block.lines[lo..hi].iter().enumerate() {
            let doc_row = seg_start + lo + rel_idx;
            let mut owned = line.clone();
            if let Some(ref q) = find_query {
                let plain = line_plain_text(&owned);
                let ranges = find_query_col_ranges(&plain, q);
                if !ranges.is_empty() {
                    let styled: Vec<(usize, usize, Style)> = ranges
                        .into_iter()
                        .map(|(sc, ec)| {
                            let st = if active_find_match == Some((doc_row, sc, ec)) {
                                find_active_style
                            } else {
                                find_match_style
                            };
                            (sc, ec, st)
                        })
                        .collect();
                    owned = Line::from(apply_col_highlights_to_spans(owned.spans, &styled));
                }
            }
            if let Some(((r0, c0), (r1, c1))) = sel_range {
                if doc_row >= r0 && doc_row <= r1 {
                    let sc = if doc_row == r0 { c0 } else { 0 };
                    let ec = if doc_row == r1 { c1 } else { usize::MAX };
                    owned = apply_selection_to_line(owned, sc, ec, sel_style);
                }
            }
            visible_lines.push(owned);
        }
        for (rel_row, cols, hit) in &seg.block.hit_rows {
            let doc_row = seg_start + *rel_row;
            if doc_row >= vp_start && doc_row < vp_end {
                hit_rows.push((doc_row, *cols, hit.clone()));
            }
        }
        for a in &seg.block.media_anchors {
            let mut shifted = a.clone();
            shifted.line_start += seg_start;
            anchors.push(shifted);
        }
    }

    let plain_lines = TimelinePlainLines {
        total_lines: total_usize,
        start_row: plain_start,
        lines: plain_buf,
    };

    let timeline_area = Rect {
        width: content_width,
        ..area
    };
    let p = Paragraph::new(visible_lines);
    frame.render_widget(p, timeline_area);

    let scrolled_up = app.settings.sticky_prompts && !app.follow_tail && app.scroll_offset > 0;
    let sticky = compute_sticky_prompts(&prompt_ranges, vp_start, height as usize, scrolled_up);
    let mut sticky_hits: Vec<HitRegion> = Vec::new();
    let hidden = app.hidden_earlier_turns;
    let total_turns = hidden + app.turns.len();
    if content_width > 0 {
        if let Some(turn_idx) = sticky.top {
            if let Some(turn) = app.turns.get(turn_idx) {
                let top_rect = Rect {
                    x: timeline_area.x,
                    y: timeline_area.y,
                    width: content_width,
                    height: 1,
                };
                frame.render_widget(Clear, top_rect);
                let mut line = build_sticky_prompt_line(
                    hidden + turn_idx,
                    total_turns,
                    turn,
                    true,
                    content_width,
                    &app.theme,
                );
                if let Some(ref q) = find_query {
                    let plain = line_plain_text(&line);
                    let ranges = find_query_col_ranges(&plain, q);
                    if !ranges.is_empty() {
                        let styled: Vec<(usize, usize, Style)> = ranges
                            .into_iter()
                            .map(|(sc, ec)| (sc, ec, find_match_style))
                            .collect();
                        line = Line::from(apply_col_highlights_to_spans(line.spans, &styled));
                    }
                }
                frame.render_widget(
                    Paragraph::new(line).style(Style::default().bg(app.theme.surface)),
                    top_rect,
                );
                sticky_hits.push(HitRegion {
                    area: top_rect,
                    hit: UiHit::JumpToTurn(turn_idx),
                });
            }
        }
        if let Some(turn_idx) = sticky.bottom {
            if let Some(turn) = app.turns.get(turn_idx) {
                let bot_rect = Rect {
                    x: timeline_area.x,
                    y: timeline_area.y + height.saturating_sub(1),
                    width: content_width,
                    height: 1,
                };
                frame.render_widget(Clear, bot_rect);
                let mut line = build_sticky_prompt_line(
                    hidden + turn_idx,
                    total_turns,
                    turn,
                    false,
                    content_width,
                    &app.theme,
                );
                if let Some(ref q) = find_query {
                    let plain = line_plain_text(&line);
                    let ranges = find_query_col_ranges(&plain, q);
                    if !ranges.is_empty() {
                        let styled: Vec<(usize, usize, Style)> = ranges
                            .into_iter()
                            .map(|(sc, ec)| (sc, ec, find_match_style))
                            .collect();
                        line = Line::from(apply_col_highlights_to_spans(line.spans, &styled));
                    }
                }
                frame.render_widget(
                    Paragraph::new(line).style(Style::default().bg(app.theme.surface)),
                    bot_rect,
                );
                sticky_hits.push(HitRegion {
                    area: bot_rect,
                    hit: UiHit::JumpToTurn(turn_idx),
                });
            }
        }
    }

    // Crop media anchors smoothly to the unobstructed timeline viewport (excluding active sticky rows),
    // keeping partially scrolled images visible down to `media_min_visible_rows` (default 1 row).
    let media_vp_start = vp_start + usize::from(sticky.top.is_some());
    let media_vp_end = vp_end.saturating_sub(usize::from(sticky.bottom.is_some()));
    let min_vis_cfg =
        crate::state::settings::clamp_media_min_visible_rows(app.settings.media_min_visible_rows)
            as usize;
    let mut visible_media = Vec::new();
    for a in anchors {
        let total_rows = a.rows.max(1) as usize;
        let a_end = a.line_start + total_rows;
        let vis_start = a.line_start.max(media_vp_start);
        let vis_end = a_end.min(media_vp_end);
        let min_needed = min_vis_cfg.min(total_rows).max(1);
        let avail_cols = content_width.saturating_sub(a.col_offset);
        let vis_cols = a.cols.min(avail_cols);
        if vis_end > vis_start && (vis_end - vis_start) >= min_needed && vis_cols >= 2 {
            visible_media.push(VisibleMediaSlot {
                screen_row: area.y + (vis_start - vp_start) as u16,
                screen_col: area.x + a.col_offset,
                cols: vis_cols,
                rows: (vis_end - vis_start) as u16,
                total_cols: a.cols.max(1),
                total_rows: a.rows.max(1),
                crop_top_rows: (vis_start - a.line_start) as u16,
                kind: a.kind,
                allow_when_overlay: false,
                redraw_tag: 0,
            });
        }
    }

    // Right-edge 1-column Minimap Rail
    if area.width >= 4 {
        let rail_x = area.x + area.width - 1;
        let denom = total_usize.max(1) as f32;
        let active_match_row = active_find_match.map(|(r, _, _)| r);
        let match_marker_fg = app.theme.find_match_bg();
        for row in 0..height {
            let line_start = (row as f32 / height.max(1) as f32) * denom;
            let line_end = ((row + 1) as f32 / height.max(1) as f32) * denom;
            let has_active_match =
                active_match_row.is_some_and(|r| (r as f32) >= line_start && (r as f32) < line_end);
            let has_match = !find_match_rows.is_empty()
                && find_match_rows
                    .iter()
                    .any(|&idx| (idx as f32) >= line_start && (idx as f32) < line_end);
            let has_prompt = prompt_indices
                .iter()
                .any(|&idx| (idx as f32) >= line_start && (idx as f32) < line_end);
            let in_viewport =
                line_end >= vp_start as f32 && line_start <= (vp_start + height as usize) as f32;
            let (ch, fg, bold) = if has_active_match {
                ("◆", app.theme.orange, true)
            } else if has_match {
                ("▪", match_marker_fg, true)
            } else if has_prompt {
                ("●", app.theme.accent, false)
            } else if in_viewport {
                ("┃", app.theme.border, false)
            } else {
                ("│", app.theme.empty_bar, false)
            };
            let cell_area = Rect {
                x: rail_x,
                y: area.y + row,
                width: 1,
                height: 1,
            };
            let style = if bold {
                Style::default().fg(fg).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(fg)
            };
            frame.render_widget(Paragraph::new(Span::styled(ch, style)), cell_area);
        }
    }

    (
        prompt_indices,
        vp_start,
        total_usize,
        hit_rows,
        visible_media,
        plain_lines,
        sticky_hits,
    )
}

#[cfg(test)]
mod tests;
