//! Multi-color, theme-aware rendering of `lovely-mermaid` Unicode diagrams.
//!
//! Uses only semantic roles from [`Theme`] (plus explicit author `classDef`
//! overrides when present in the Mermaid source), so diagrams adapt live to
//! dark themes, light themes, ANSI terminal mode, and user color overrides.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::ui::text::sanitize_terminal_text;
use crate::ui::theme::Theme;

fn is_false(b: &bool) -> bool {
    !*b
}

/// Semantic cell role emitted by `lovely-mermaid`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MermaidRole {
    Border,
    Text,
    Edge,
    EdgeLabel,
    Title,
    #[serde(other)]
    None,
}

/// One styled run of cells from `lovely-mermaid`, with any author `classDef`
/// properties already resolved to normalized `#rrggbb` colors.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MermaidSpan {
    pub text: String,
    pub role: MermaidRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
}

/// Rendered Mermaid Unicode art: plain lines plus optional semantic spans and
/// diagram kind (e.g. `flowchart`, `sequence`, `pie`, `gitgraph`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct MermaidDiagram {
    pub plain: Vec<String>,
    #[serde(default)]
    pub styled: Vec<Vec<MermaidSpan>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl MermaidDiagram {
    #[cfg(test)]
    pub fn from_plain(plain: Vec<String>) -> Self {
        Self {
            plain,
            styled: Vec::new(),
            kind: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.plain.is_empty() && self.styled.is_empty()
    }

    pub fn line_count(&self) -> usize {
        if !self.styled.is_empty() {
            self.styled.len()
        } else {
            self.plain.len()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoxShape {
    Rect,
    Round,
    Diamond,
}

impl BoxShape {
    fn from_tl(s: &str) -> Option<Self> {
        match s {
            "┌" => Some(Self::Rect),
            "╭" => Some(Self::Round),
            "╔" => Some(Self::Diamond),
            _ => None,
        }
    }

    fn tr(self) -> &'static str {
        match self {
            Self::Rect => "┐",
            Self::Round => "╮",
            Self::Diamond => "╗",
        }
    }

    fn bl(self) -> &'static str {
        match self {
            Self::Rect => "└",
            Self::Round => "╰",
            Self::Diamond => "╚",
        }
    }

    fn br(self) -> &'static str {
        match self {
            Self::Rect => "┘",
            Self::Round => "╯",
            Self::Diamond => "╝",
        }
    }
}

#[derive(Debug, Clone)]
struct DetectedBox {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    shape: BoxShape,
    has_edge_title: bool,
    is_group: bool,
    parent: Option<usize>,
    depth: usize,
    /// First internal horizontal compartment divider row (`├────┤`), if any.
    first_divider_y: Option<usize>,
}

#[derive(Debug, Clone)]
struct GridCell {
    /// Display text for this column, or empty string for the trailing column of a wide glyph.
    glyph: String,
    is_cont: bool,
    role: MermaidRole,
    stroke: Option<String>,
    color: Option<String>,
    fill: Option<String>,
    bold: bool,
}

impl GridCell {
    fn has_class_override(&self) -> bool {
        self.stroke.is_some() || self.color.is_some() || self.fill.is_some() || self.bold
    }
}

fn is_horiz_border(g: &str) -> bool {
    matches!(
        g,
        "─" | "═"
            | "┬"
            | "┴"
            | "┼"
            | "╤"
            | "╧"
            | "╪"
            | "╌"
            | "┄"
            | "━"
            | "┯"
            | "┷"
            | "┳"
            | "┻"
    )
}

fn is_vert_border(g: &str) -> bool {
    matches!(
        g,
        "│" | "║"
            | "├"
            | "┤"
            | "┼"
            | "╟"
            | "╢"
            | "╫"
            | "┆"
            | "┊"
            | "┃"
            | "┠"
            | "┨"
            | "┣"
            | "┫"
    )
}

fn is_arrow_or_marker(g: &str) -> bool {
    matches!(
        g,
        "▼" | "▲" | "▶" | "◀" | "►" | "◄" | "◆" | "◇" | "●" | "×" | "o"
    )
}

fn is_box_drawing_char(c: char) -> bool {
    ('\u{2500}'..='\u{257F}').contains(&c)
}

fn is_arrow_or_marker_char(c: char) -> bool {
    matches!(c, '▼' | '▲' | '▶' | '◀' | '►' | '◄' | '◆' | '◇' | '●')
}

/// Ordered multi-color theme palette for groups, slices, participants, and lanes.
fn group_palette(theme: &Theme) -> [Color; 6] {
    [
        theme.magenta,
        theme.green,
        theme.blue,
        theme.orange,
        theme.yellow,
        theme.cyan,
    ]
}

fn series_palette(theme: &Theme) -> [Color; 6] {
    [
        theme.blue,
        theme.green,
        theme.magenta,
        theme.orange,
        theme.cyan,
        theme.yellow,
    ]
}

/// Build a 2D cell grid from `lovely-mermaid`'s styled rows, preserving wide-glyph columns.
fn build_grid(styled: &[Vec<MermaidSpan>]) -> Vec<Vec<GridCell>> {
    let mut rows = Vec::with_capacity(styled.len());
    for row in styled {
        let mut cells = Vec::new();
        for span in row {
            let clean = sanitize_terminal_text(&span.text);
            for g in clean.graphemes(true) {
                let w = g.width().max(1);
                cells.push(GridCell {
                    glyph: g.to_string(),
                    is_cont: false,
                    role: span.role,
                    stroke: span.stroke.clone(),
                    color: span.color.clone(),
                    fill: span.fill.clone(),
                    bold: span.bold,
                });
                for _ in 1..w {
                    cells.push(GridCell {
                        glyph: String::new(),
                        is_cont: true,
                        role: span.role,
                        stroke: span.stroke.clone(),
                        color: span.color.clone(),
                        fill: span.fill.clone(),
                        bold: span.bold,
                    });
                }
            }
        }
        rows.push(cells);
    }
    rows
}

fn cell_at(grid: &[Vec<GridCell>], x: usize, y: usize) -> Option<&GridCell> {
    grid.get(y).and_then(|r| r.get(x))
}

/// Detect all rectangular boxes (`┌─┐`, `╭─╮`, `╔═╗`) drawn with `MermaidRole::Border`.
fn detect_boxes(grid: &[Vec<GridCell>]) -> Vec<DetectedBox> {
    let h = grid.len();
    let mut boxes = Vec::new();

    for y0 in 0..h {
        let row = &grid[y0];
        for (x0, cell) in row.iter().enumerate() {
            if cell.role != MermaidRole::Border || cell.is_cont {
                continue;
            }
            let Some(shape) = BoxShape::from_tl(&cell.glyph) else {
                continue;
            };

            // Scan along the top edge for the matching top-right corner.
            let mut x1_found = None;
            let mut top_has_text = false;
            let mut top_has_horiz = false;
            for (x, c) in row.iter().enumerate().skip(x0 + 1) {
                if c.is_cont {
                    continue;
                }
                if c.role == MermaidRole::Border {
                    if c.glyph == shape.tr() {
                        x1_found = Some(x);
                        break;
                    }
                    if is_horiz_border(&c.glyph) {
                        top_has_horiz = true;
                        continue;
                    }
                    break;
                }
                if c.role == MermaidRole::Text {
                    top_has_text = true;
                    continue;
                }
                break;
            }

            let Some(x1) = x1_found else { continue };
            if x1 <= x0 + 1 || (!top_has_horiz && !top_has_text) {
                continue;
            }

            // Walk down left and right walls until matching bottom corners.
            let mut y1_found = None;
            for y in (y0 + 1)..h {
                let Some(lc) = cell_at(grid, x0, y) else {
                    break;
                };
                let Some(rc) = cell_at(grid, x1, y) else {
                    break;
                };
                if lc.role == MermaidRole::Border
                    && rc.role == MermaidRole::Border
                    && lc.glyph == shape.bl()
                    && rc.glyph == shape.br()
                {
                    // Validate bottom edge: all cells between x0+1..x1 must be horizontal border or text.
                    let mut bot_ok = true;
                    let mut bot_has_text = false;
                    let mut bot_has_horiz = false;
                    for x in (x0 + 1)..x1 {
                        let Some(bc) = cell_at(grid, x, y) else {
                            bot_ok = false;
                            break;
                        };
                        if bc.is_cont {
                            continue;
                        }
                        if bc.role == MermaidRole::Border && is_horiz_border(&bc.glyph) {
                            bot_has_horiz = true;
                        } else if bc.role == MermaidRole::Text {
                            bot_has_text = true;
                        } else {
                            bot_ok = false;
                            break;
                        }
                    }
                    if bot_ok && (bot_has_horiz || bot_has_text) {
                        y1_found = Some((y, bot_has_text));
                    }
                    break;
                }
                if lc.role != MermaidRole::Border
                    || rc.role != MermaidRole::Border
                    || !is_vert_border(&lc.glyph)
                    || !is_vert_border(&rc.glyph)
                {
                    break;
                }
            }

            let Some((y1, bot_has_text)) = y1_found else {
                continue;
            };
            if y1 <= y0 + 1 {
                continue;
            }

            // Detect first internal horizontal compartment divider (`├────┤`) for class/ER boxes.
            let mut first_divider_y = None;
            for y in (y0 + 1)..y1 {
                let lc = cell_at(grid, x0, y);
                let rc = cell_at(grid, x1, y);
                if lc.is_some_and(|c| c.role == MermaidRole::Border && c.glyph == "├")
                    && rc.is_some_and(|c| c.role == MermaidRole::Border && c.glyph == "┤")
                    && ((x0 + 1)..x1).all(|x| {
                        cell_at(grid, x, y).is_some_and(|c| {
                            c.is_cont
                                || (c.role == MermaidRole::Border && is_horiz_border(&c.glyph))
                        })
                    })
                {
                    first_divider_y = Some(y);
                    break;
                }
            }

            boxes.push(DetectedBox {
                x0,
                y0,
                x1,
                y1,
                shape,
                has_edge_title: top_has_text || bot_has_text,
                is_group: top_has_text || bot_has_text,
                parent: None,
                depth: 0,
                first_divider_y,
            });
        }
    }

    // Establish strict containment hierarchy (smallest strictly enclosing box is immediate parent).
    let n = boxes.len();
    for i in 0..n {
        let mut best_parent: Option<(usize, usize)> = None; // (idx, area)
        let mut depth = 0usize;
        for j in 0..n {
            if i == j {
                continue;
            }
            if boxes[j].x0 < boxes[i].x0
                && boxes[j].y0 < boxes[i].y0
                && boxes[j].x1 > boxes[i].x1
                && boxes[j].y1 > boxes[i].y1
            {
                depth += 1;
                let area = (boxes[j].x1 - boxes[j].x0) * (boxes[j].y1 - boxes[j].y0);
                if best_parent.is_none_or(|(_, best_area)| area < best_area) {
                    best_parent = Some((j, area));
                }
            }
        }
        boxes[i].depth = depth;
        if let Some((p, _)) = best_parent {
            boxes[i].parent = Some(p);
            boxes[p].is_group = true;
        }
    }

    boxes
}

/// Assign distinct theme palette colors to every detected box.
fn assign_box_colors(boxes: &[DetectedBox], kind: Option<&str>, theme: &Theme) -> Vec<Color> {
    let mut colors = vec![theme.blue; boxes.len()];
    let g_pal = group_palette(theme);
    let s_pal = series_palette(theme);

    // Sequence diagrams: color top-row participant boxes distinctly across the series palette.
    if kind == Some("sequence") {
        let min_y = boxes.iter().map(|b| b.y0).min().unwrap_or(0);
        let mut participants: Vec<usize> = (0..boxes.len())
            .filter(|&i| boxes[i].y0 == min_y && !boxes[i].is_group)
            .collect();
        participants.sort_by_key(|&i| boxes[i].x0);
        for (idx, &bi) in participants.iter().enumerate() {
            colors[bi] = s_pal[idx % s_pal.len()];
        }
        for (i, b) in boxes.iter().enumerate() {
            if b.y0 != min_y {
                colors[i] = if b.is_group {
                    theme.magenta
                } else {
                    theme.yellow
                };
            }
        }
        return colors;
    }

    // Assign group (subgraph / composite state) colors in BFS order (shallowest first,
    // then top-to-bottom, left-to-right), ensuring children never match their parent.
    let mut group_indices: Vec<usize> = (0..boxes.len()).filter(|&i| boxes[i].is_group).collect();
    group_indices.sort_by_key(|&i| (boxes[i].depth, boxes[i].y0, boxes[i].x0));
    let mut next_slot = 0usize;
    for &gi in &group_indices {
        let parent_color = boxes[gi].parent.map(|p| colors[p]);
        let mut chosen = g_pal[next_slot % g_pal.len()];
        next_slot += 1;
        for _ in 0..g_pal.len() {
            if parent_color != Some(chosen) {
                break;
            }
            chosen = g_pal[next_slot % g_pal.len()];
            next_slot += 1;
        }
        colors[gi] = chosen;
    }

    // Assign leaf box colors by shape, shifting to a contrasting role if equal to parent group.
    for (i, b) in boxes.iter().enumerate() {
        if b.is_group {
            continue;
        }
        let parent_color = b.parent.map(|p| colors[p]);
        let base = match b.shape {
            BoxShape::Diamond => {
                if parent_color != Some(theme.yellow) {
                    theme.yellow
                } else if parent_color != Some(theme.orange) {
                    theme.orange
                } else {
                    theme.cyan
                }
            }
            BoxShape::Round => {
                if parent_color == Some(theme.magenta) {
                    theme.cyan
                } else {
                    theme.magenta
                }
            }
            BoxShape::Rect => {
                if parent_color == Some(theme.blue) {
                    theme.cyan
                } else {
                    theme.blue
                }
            }
        };
        colors[i] = base;
    }

    colors
}

fn on_box_perimeter(b: &DetectedBox, x: usize, y: usize) -> bool {
    let on_tb = (y == b.y0 || y == b.y1) && x >= b.x0 && x <= b.x1;
    let on_lr = (x == b.x0 || x == b.x1) && y >= b.y0 && y <= b.y1;
    on_tb || on_lr
}

fn inside_box(b: &DetectedBox, x: usize, y: usize) -> bool {
    x > b.x0 && x < b.x1 && y > b.y0 && y < b.y1
}

/// Apply explicit author `classDef` overrides on top of a themed fallback style.
fn apply_class_override(cell: &GridCell, base: Style, theme: &Theme) -> Style {
    let mut style = base;
    let fg_spec = match cell.role {
        MermaidRole::Border => cell.stroke.as_deref().or(cell.color.as_deref()),
        MermaidRole::Edge => None,
        _ => cell.color.as_deref(),
    };
    let explicit_fg = fg_spec.and_then(|spec| theme.color(spec));
    let explicit_bg = cell.fill.as_deref().and_then(|spec| theme.color(spec));

    if let Some(bg) = explicit_bg {
        style = style.bg(bg);
        if let Some(fg) = explicit_fg {
            style = style.fg(fg);
        } else {
            style = style.fg(theme.contrast_fg(bg));
        }
    } else if let Some(fg) = explicit_fg {
        style = style.fg(fg);
    }

    if cell.bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    style
}

/// Compute style for a single cell on the 2D grid.
fn style_cell(
    grid: &[Vec<GridCell>],
    boxes: &[DetectedBox],
    box_colors: &[Color],
    kind: Option<&str>,
    x: usize,
    y: usize,
    cell: &GridCell,
    pie_slice_idx: Option<usize>,
    seq_divider_row: bool,
    seq_lifeline_cols: &[usize],
    mindmap_depth: Option<usize>,
    theme: &Theme,
) -> Style {
    let base = match kind {
        Some("pie") => match cell.role {
            MermaidRole::Title => Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            MermaidRole::Text => Style::default().fg(theme.fg_bright),
            MermaidRole::Edge => {
                let pal = series_palette(theme);
                let idx = pie_slice_idx.unwrap_or(y);
                Style::default().fg(pal[idx % pal.len()])
            }
            MermaidRole::Border => Style::default().fg(theme.empty_bar),
            MermaidRole::EdgeLabel => Style::default().fg(theme.yellow),
            MermaidRole::None => Style::default(),
        },
        Some("gitgraph") => match cell.role {
            MermaidRole::Edge => {
                let pal = series_palette(theme);
                let lane = x / 2;
                let mut st = Style::default().fg(pal[lane % pal.len()]);
                if cell.glyph == "●" {
                    st = st.add_modifier(Modifier::BOLD);
                }
                st
            }
            MermaidRole::EdgeLabel => {
                // Distinguish branch `(name)`, tag `[tag]`, and merge `⇐ branch` badges.
                let row = &grid[y];
                let mut start = x;
                while start > 0 && row[start - 1].role == MermaidRole::EdgeLabel {
                    start -= 1;
                }
                let lead = row.get(start).map(|c| c.glyph.as_str()).unwrap_or("");
                let color = match lead {
                    "[" => theme.green,
                    "⇐" => theme.magenta,
                    _ => theme.yellow,
                };
                Style::default().fg(color)
            }
            MermaidRole::Text => Style::default().fg(theme.fg_bright),
            MermaidRole::Title => Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            MermaidRole::Border => Style::default().fg(theme.border),
            MermaidRole::None => Style::default(),
        },
        Some("mindmap") => match cell.role {
            MermaidRole::Edge => Style::default().fg(theme.muted),
            MermaidRole::Text => {
                let depth = mindmap_depth.unwrap_or(0);
                let pal = series_palette(theme);
                match depth {
                    0 => Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                    1 => Style::default().fg(pal[0]).add_modifier(Modifier::BOLD),
                    d => Style::default().fg(pal[(d - 1) % pal.len()]),
                }
            }
            MermaidRole::Title => Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            MermaidRole::EdgeLabel => Style::default()
                .fg(theme.yellow)
                .add_modifier(Modifier::ITALIC),
            MermaidRole::Border => Style::default().fg(theme.blue),
            MermaidRole::None => Style::default(),
        },
        Some("timeline") => match cell.role {
            MermaidRole::Title => Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            MermaidRole::Text => Style::default().fg(theme.blue).add_modifier(Modifier::BOLD),
            MermaidRole::Edge => Style::default().fg(theme.cyan),
            MermaidRole::EdgeLabel => Style::default().fg(theme.fg_bright),
            MermaidRole::Border => Style::default().fg(theme.border),
            MermaidRole::None => Style::default(),
        },
        _ => style_box_diagram_cell(
            boxes,
            box_colors,
            kind,
            x,
            y,
            cell,
            seq_divider_row,
            seq_lifeline_cols,
            theme,
        ),
    };

    if cell.has_class_override() {
        apply_class_override(cell, base, theme)
    } else {
        base
    }
}

fn style_box_diagram_cell(
    boxes: &[DetectedBox],
    box_colors: &[Color],
    kind: Option<&str>,
    x: usize,
    y: usize,
    cell: &GridCell,
    seq_divider_row: bool,
    seq_lifeline_cols: &[usize],
    theme: &Theme,
) -> Style {
    match cell.role {
        MermaidRole::Border => {
            // Find the deepest box whose perimeter includes (x, y).
            let mut perim_match: Option<(usize, usize)> = None; // (idx, depth)
            for (i, b) in boxes.iter().enumerate() {
                if on_box_perimeter(b, x, y) && perim_match.is_none_or(|(_, d)| b.depth >= d) {
                    perim_match = Some((i, b.depth));
                }
            }
            if let Some((bi, _)) = perim_match {
                return Style::default().fg(box_colors[bi]);
            }
            // Internal compartment divider (`├────┤`) inside a class/ER box.
            for b in boxes {
                if inside_box(b, x, y) && !b.is_group {
                    return Style::default().fg(theme.border);
                }
            }
            Style::default().fg(theme.blue)
        }
        MermaidRole::Text => {
            // Check if this text sits inline on a group frame's top/bottom border (subgraph title).
            for (i, b) in boxes.iter().enumerate() {
                if b.is_group
                    && b.has_edge_title
                    && (y == b.y0 || y == b.y1)
                    && x > b.x0
                    && x < b.x1
                {
                    return Style::default()
                        .fg(box_colors[i])
                        .add_modifier(Modifier::BOLD);
                }
            }
            // Find the deepest leaf box enclosing this text.
            let mut inner_box: Option<(usize, usize)> = None;
            for (i, b) in boxes.iter().enumerate() {
                if !b.is_group && inside_box(b, x, y) && inner_box.is_none_or(|(_, d)| b.depth >= d)
                {
                    inner_box = Some((i, b.depth));
                }
            }
            if let Some((bi, _)) = inner_box {
                let b = &boxes[bi];
                if kind == Some("sequence") {
                    let min_y = boxes.iter().map(|bx| bx.y0).min().unwrap_or(0);
                    if b.y0 == min_y {
                        return Style::default()
                            .fg(theme.fg_bright)
                            .add_modifier(Modifier::BOLD);
                    }
                }
                if matches!(kind, Some("class" | "er")) {
                    return match b.first_divider_y {
                        Some(div_y) if y < div_y => Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD),
                        Some(_) => Style::default().fg(theme.fg),
                        None => Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD),
                    };
                }
            }
            Style::default().fg(theme.fg_bright)
        }
        MermaidRole::Edge => {
            if is_arrow_or_marker(&cell.glyph) {
                return Style::default().fg(theme.orange);
            }
            if kind == Some("sequence") {
                if seq_divider_row {
                    return Style::default().fg(theme.border);
                }
                if cell.glyph == "│" && seq_lifeline_cols.contains(&x) {
                    return Style::default().fg(theme.muted);
                }
            }
            Style::default().fg(theme.cyan)
        }
        MermaidRole::EdgeLabel => {
            if kind == Some("sequence") && seq_divider_row {
                return Style::default()
                    .fg(theme.magenta)
                    .add_modifier(Modifier::BOLD);
            }
            Style::default()
                .fg(theme.yellow)
                .add_modifier(Modifier::ITALIC)
        }
        MermaidRole::Title => Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
        MermaidRole::None => Style::default(),
    }
}

/// Convert a [`MermaidDiagram`] into themed multi-color rows of ratatui [`Span`]s.
///
/// When `styled` spans are present, colors every element semantically using
/// [`Theme`] roles (plus explicit author `classDef` overrides). When only
/// `plain` lines are available (e.g. legacy cached slots), applies a clean
/// character-class fallback so borders, arrows, and labels still separate visually.
pub fn style_mermaid_lines(diagram: &MermaidDiagram, theme: &Theme) -> Vec<Vec<Span<'static>>> {
    if diagram.styled.is_empty() {
        return diagram
            .plain
            .iter()
            .map(|line| style_plain_fallback_line(line, theme))
            .collect();
    }

    let grid = build_grid(&diagram.styled);
    let kind = diagram.kind.as_deref();
    let boxes = detect_boxes(&grid);
    let box_colors = assign_box_colors(&boxes, kind, theme);

    // Sequence diagram helper: participant lifeline columns (center of top-row participant boxes).
    let seq_lifeline_cols: Vec<usize> = if kind == Some("sequence") {
        let min_y = boxes.iter().map(|b| b.y0).min().unwrap_or(0);
        boxes
            .iter()
            .filter(|b| b.y0 == min_y && !b.is_group)
            .map(|b| (b.x0 + b.x1) / 2)
            .collect()
    } else {
        Vec::new()
    };

    let mut pie_slice_counter = 0usize;
    let mut out = Vec::with_capacity(grid.len());

    for (y, row) in grid.iter().enumerate() {
        let pie_slice_idx =
            if kind == Some("pie") && row.iter().any(|c| c.role == MermaidRole::Edge) {
                let idx = pie_slice_counter;
                pie_slice_counter += 1;
                Some(idx)
            } else {
                None
            };

        let seq_divider_row =
            kind == Some("sequence") && row.iter().any(|c| c.role == MermaidRole::EdgeLabel);

        let mindmap_depth = if kind == Some("mindmap") {
            let prefix_cols = row
                .iter()
                .take_while(|c| c.role == MermaidRole::Edge)
                .count();
            Some(if prefix_cols == 0 {
                0
            } else {
                prefix_cols.div_ceil(4)
            })
        } else {
            None
        };

        // Trim trailing unstyled filler whitespace while keeping classed `fill` padding intact.
        let visible_len = row
            .iter()
            .rposition(|c| c.has_class_override() || c.role != MermaidRole::None || c.glyph != " ")
            .map(|i| i + 1)
            .unwrap_or(0);

        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut cur_style: Option<Style> = None;
        let mut cur_text = String::new();

        for (x, cell) in row.iter().take(visible_len).enumerate() {
            if cell.is_cont {
                continue;
            }
            let st = style_cell(
                &grid,
                &boxes,
                &box_colors,
                kind,
                x,
                y,
                cell,
                pie_slice_idx,
                seq_divider_row,
                &seq_lifeline_cols,
                mindmap_depth,
                theme,
            );
            if cur_style == Some(st) {
                cur_text.push_str(&cell.glyph);
            } else {
                if !cur_text.is_empty() {
                    spans.push(Span::styled(
                        std::mem::take(&mut cur_text),
                        cur_style.unwrap_or_default(),
                    ));
                }
                cur_style = Some(st);
                cur_text.push_str(&cell.glyph);
            }
        }
        if !cur_text.is_empty() {
            spans.push(Span::styled(cur_text, cur_style.unwrap_or_default()));
        }
        out.push(spans);
    }

    out
}

/// Graceful fallback for legacy slots that only carry plain `text_lines`.
fn style_plain_fallback_line(line: &str, theme: &Theme) -> Vec<Span<'static>> {
    let clean = sanitize_terminal_text(line);
    let mut spans = Vec::new();
    let mut cur_style: Option<Style> = None;
    let mut cur_text = String::new();

    for ch in clean.chars() {
        let st = if is_arrow_or_marker_char(ch) {
            Style::default().fg(theme.orange)
        } else if is_box_drawing_char(ch) {
            Style::default().fg(theme.cyan)
        } else if ch.is_whitespace() {
            Style::default()
        } else {
            Style::default().fg(theme.fg_bright)
        };
        if cur_style == Some(st) {
            cur_text.push(ch);
        } else {
            if !cur_text.is_empty() {
                spans.push(Span::styled(
                    std::mem::take(&mut cur_text),
                    cur_style.unwrap_or_default(),
                ));
            }
            cur_style = Some(st);
            cur_text.push(ch);
        }
    }
    if !cur_text.is_empty() {
        spans.push(Span::styled(cur_text, cur_style.unwrap_or_default()));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, role: MermaidRole) -> MermaidSpan {
        MermaidSpan {
            text: text.to_string(),
            role,
            stroke: None,
            color: None,
            fill: None,
            bold: false,
        }
    }

    fn distinct_fgs(rows: &[Vec<Span<'static>>]) -> Vec<Color> {
        let mut colors = Vec::new();
        for row in rows {
            for s in row {
                if s.content.trim().is_empty() {
                    continue;
                }
                if let Some(fg) = s.style.fg {
                    if !colors.contains(&fg) {
                        colors.push(fg);
                    }
                }
            }
        }
        colors
    }

    fn find_span<'a>(rows: &'a [Vec<Span<'static>>], needle: &str) -> Option<&'a Span<'static>> {
        rows.iter()
            .flat_map(|r| r.iter())
            .find(|s| s.content.contains(needle))
    }

    #[test]
    fn flowchart_with_nested_subgraphs_uses_distinct_theme_colors() {
        let theme = Theme::terminal_ansi();
        // Two sibling subgraphs, one containing a nested box, plus an edge with arrowhead and label.
        let diagram = MermaidDiagram {
            kind: Some("flowchart".into()),
            plain: vec![],
            styled: vec![
                vec![
                    span("┌", MermaidRole::Border),
                    span(" API ", MermaidRole::Text),
                    span("────────┐", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("┌─────────┐", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                    span(" GET /v1 ", MermaidRole::Text),
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("└─────────┘", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![span("└──────┬──────┘", MermaidRole::Border)],
                vec![
                    span("       ", MermaidRole::None),
                    span("│", MermaidRole::Edge),
                    span("Yes", MermaidRole::EdgeLabel),
                ],
                vec![
                    span("       ", MermaidRole::None),
                    span("▼", MermaidRole::Edge),
                ],
                vec![
                    span("┌", MermaidRole::Border),
                    span(" Eval ", MermaidRole::Text),
                    span("───────┐", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("╔═════════╗", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("║", MermaidRole::Border),
                    span(" Check?  ", MermaidRole::Text),
                    span("║", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("╚═════════╝", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![span("└─────────────┘", MermaidRole::Border)],
            ],
        };

        let styled_rows = style_mermaid_lines(&diagram, &theme);
        // Subgraph 1 title is bold magenta; Subgraph 2 title is bold green (distinct!).
        let api_title = find_span(&styled_rows, "API").unwrap();
        assert_eq!(api_title.style.fg, Some(theme.magenta));
        assert!(api_title.style.add_modifier.contains(Modifier::BOLD));

        let eval_title = find_span(&styled_rows, "Eval").unwrap();
        assert_eq!(eval_title.style.fg, Some(theme.green));
        assert!(eval_title.style.add_modifier.contains(Modifier::BOLD));

        // Inner rect box border is blue; inner diamond box border is yellow.
        let rect_top = find_span(&styled_rows, "┌─────────┐").unwrap();
        assert_eq!(rect_top.style.fg, Some(theme.blue));

        let diamond_top = find_span(&styled_rows, "╔═════════╗").unwrap();
        assert_eq!(diamond_top.style.fg, Some(theme.yellow));

        // Node text is fg_bright.
        let node_text = find_span(&styled_rows, "GET /v1").unwrap();
        assert_eq!(node_text.style.fg, Some(theme.fg_bright));

        // Edge connector is cyan, arrowhead is orange, edge label is italic yellow.
        let edge_line = find_span(&styled_rows, "│").unwrap();
        assert!(styled_rows[5]
            .iter()
            .any(|s| s.content.contains('│') && s.style.fg == Some(theme.cyan)));
        let _ = edge_line;

        let arrow = find_span(&styled_rows, "▼").unwrap();
        assert_eq!(arrow.style.fg, Some(theme.orange));

        let label = find_span(&styled_rows, "Yes").unwrap();
        assert_eq!(label.style.fg, Some(theme.yellow));
        assert!(label.style.add_modifier.contains(Modifier::ITALIC));

        // Overall diagram uses many distinct theme colors.
        assert!(distinct_fgs(&styled_rows).len() >= 5);
    }

    #[test]
    fn honors_author_class_def_fill_stroke_color_and_contrast() {
        let theme = Theme::terminal_ansi();
        let diagram = MermaidDiagram {
            kind: Some("flowchart".into()),
            plain: vec![],
            styled: vec![
                vec![MermaidSpan {
                    text: "┌─────┐".into(),
                    role: MermaidRole::Border,
                    stroke: Some("#58a6ff".into()),
                    color: None,
                    fill: Some("#1e3a5f".into()),
                    bold: false,
                }],
                vec![
                    MermaidSpan {
                        text: "│".into(),
                        role: MermaidRole::Border,
                        stroke: Some("#58a6ff".into()),
                        color: None,
                        fill: Some("#1e3a5f".into()),
                        bold: false,
                    },
                    MermaidSpan {
                        text: " Hi! ".into(),
                        role: MermaidRole::Text,
                        stroke: Some("#58a6ff".into()),
                        color: None,
                        fill: Some("#1e3a5f".into()),
                        bold: true,
                    },
                    MermaidSpan {
                        text: "│".into(),
                        role: MermaidRole::Border,
                        stroke: Some("#58a6ff".into()),
                        color: None,
                        fill: Some("#1e3a5f".into()),
                        bold: false,
                    },
                ],
                vec![MermaidSpan {
                    text: "└─────┘".into(),
                    role: MermaidRole::Border,
                    stroke: Some("#58a6ff".into()),
                    color: None,
                    fill: Some("#1e3a5f".into()),
                    bold: false,
                }],
            ],
        };

        let rows = style_mermaid_lines(&diagram, &theme);
        let top = find_span(&rows, "┌─────┐").unwrap();
        assert_eq!(top.style.fg, Some(Color::Rgb(0x58, 0xa6, 0xff)));
        assert_eq!(top.style.bg, Some(Color::Rgb(0x1e, 0x3a, 0x5f)));

        let hi = find_span(&rows, "Hi!").unwrap();
        // Dark fill with no explicit `color` picks high-contrast light foreground automatically.
        assert_eq!(hi.style.bg, Some(Color::Rgb(0x1e, 0x3a, 0x5f)));
        assert_eq!(hi.style.fg, Some(Color::Rgb(245, 245, 250)));
        assert!(hi.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn pie_gitgraph_mindmap_and_sequence_use_multiple_theme_colors() {
        let theme = Theme::terminal_ansi();

        // Pie: distinct slice bar colors + empty_bar + title.
        let pie = MermaidDiagram {
            kind: Some("pie".into()),
            plain: vec![],
            styled: vec![
                vec![span("Pets", MermaidRole::Title)],
                vec![
                    span("Dogs ", MermaidRole::Text),
                    span("█████", MermaidRole::Edge),
                    span("░░░░░", MermaidRole::Border),
                    span(" 50%", MermaidRole::EdgeLabel),
                ],
                vec![
                    span("Cats ", MermaidRole::Text),
                    span("███", MermaidRole::Edge),
                    span("░░░░░░░", MermaidRole::Border),
                    span(" 30%", MermaidRole::EdgeLabel),
                ],
            ],
        };
        let pie_rows = style_mermaid_lines(&pie, &theme);
        let bar1 = pie_rows[1]
            .iter()
            .find(|s| s.content.contains("█████"))
            .unwrap();
        let bar2 = pie_rows[2]
            .iter()
            .find(|s| s.content.contains("███"))
            .unwrap();
        assert_ne!(bar1.style.fg, bar2.style.fg);
        assert_eq!(
            find_span(&pie_rows, "░░░░░").unwrap().style.fg,
            Some(theme.empty_bar)
        );

        // GitGraph: distinct lane colors and distinct branch/tag/merge badge colors.
        let git = MermaidDiagram {
            kind: Some("gitgraph".into()),
            plain: vec![],
            styled: vec![vec![
                span("●", MermaidRole::Edge),
                span(" ", MermaidRole::None),
                span("●", MermaidRole::Edge),
                span(" ", MermaidRole::None),
                span("(main)", MermaidRole::EdgeLabel),
                span(" ", MermaidRole::None),
                span("[v1]", MermaidRole::EdgeLabel),
                span(" ", MermaidRole::None),
                span("⇐ feat", MermaidRole::EdgeLabel),
            ]],
        };
        let git_rows = style_mermaid_lines(&git, &theme);
        assert_eq!(
            find_span(&git_rows, "(main)").unwrap().style.fg,
            Some(theme.yellow)
        );
        assert_eq!(
            find_span(&git_rows, "[v1]").unwrap().style.fg,
            Some(theme.green)
        );
        assert_eq!(
            find_span(&git_rows, "⇐ feat").unwrap().style.fg,
            Some(theme.magenta)
        );

        // Mindmap: depth-colored text nodes.
        let mm = MermaidDiagram {
            kind: Some("mindmap".into()),
            plain: vec![],
            styled: vec![
                vec![span("Root", MermaidRole::Text)],
                vec![
                    span("├── ", MermaidRole::Edge),
                    span("Child", MermaidRole::Text),
                ],
                vec![
                    span("│   └── ", MermaidRole::Edge),
                    span("Leaf", MermaidRole::Text),
                ],
            ],
        };
        let mm_rows = style_mermaid_lines(&mm, &theme);
        assert_eq!(
            find_span(&mm_rows, "Root").unwrap().style.fg,
            Some(theme.accent)
        );
        assert_eq!(
            find_span(&mm_rows, "Child").unwrap().style.fg,
            Some(theme.blue)
        );
        assert_eq!(
            find_span(&mm_rows, "Leaf").unwrap().style.fg,
            Some(theme.green)
        );

        // Sequence: distinct participant box colors and muted lifelines.
        let seq = MermaidDiagram {
            kind: Some("sequence".into()),
            plain: vec![],
            styled: vec![
                vec![
                    span("┌─────┐", MermaidRole::Border),
                    span("  ", MermaidRole::None),
                    span("┌───┐", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span("Alice", MermaidRole::Text),
                    span("│", MermaidRole::Border),
                    span("  ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                    span("Bob", MermaidRole::Text),
                    span("│", MermaidRole::Border),
                ],
                vec![
                    span("└──┬──┘", MermaidRole::Border),
                    span("  ", MermaidRole::None),
                    span("└─┬─┘", MermaidRole::Border),
                ],
                vec![
                    span("   ", MermaidRole::None),
                    span("│", MermaidRole::Edge),
                    span("      ", MermaidRole::None),
                    span("│", MermaidRole::Edge),
                ],
            ],
        };
        let seq_rows = style_mermaid_lines(&seq, &theme);
        assert_eq!(
            find_span(&seq_rows, "┌─────┐").unwrap().style.fg,
            Some(theme.blue)
        );
        assert_eq!(
            find_span(&seq_rows, "┌───┐").unwrap().style.fg,
            Some(theme.green)
        );
        assert!(seq_rows[3]
            .iter()
            .any(|s| s.content.contains('│') && s.style.fg == Some(theme.muted)));
    }

    #[test]
    fn plain_fallback_separates_borders_arrows_and_text_and_sanitizes_escapes() {
        let theme = Theme::terminal_ansi();
        let diagram = MermaidDiagram::from_plain(vec![
            "┌──┐".into(),
            "│\x1b[31mOK\x1b[0m│ ▼".into(),
            "└──┘".into(),
        ]);
        let rows = style_mermaid_lines(&diagram, &theme);
        assert_eq!(find_span(&rows, "┌──┐").unwrap().style.fg, Some(theme.cyan));
        assert_eq!(
            find_span(&rows, "OK").unwrap().style.fg,
            Some(theme.fg_bright)
        );
        assert_eq!(find_span(&rows, "▼").unwrap().style.fg, Some(theme.orange));
        // No ANSI escape sequence survives sanitization.
        assert!(!rows
            .iter()
            .flat_map(|r| r.iter())
            .any(|s| s.content.contains('\x1b')));
    }

    #[test]
    fn class_diagram_highlights_header_differently_from_members() {
        let theme = Theme::terminal_ansi();
        let diagram = MermaidDiagram {
            kind: Some("class".into()),
            plain: vec![],
            styled: vec![
                vec![span("┌────────┐", MermaidRole::Border)],
                vec![
                    span("│", MermaidRole::Border),
                    span(" Animal ", MermaidRole::Text),
                    span("│", MermaidRole::Border),
                ],
                vec![span("├────────┤", MermaidRole::Border)],
                vec![
                    span("│", MermaidRole::Border),
                    span(" +age   ", MermaidRole::Text),
                    span("│", MermaidRole::Border),
                ],
                vec![span("└────────┘", MermaidRole::Border)],
            ],
        };
        let rows = style_mermaid_lines(&diagram, &theme);
        let header = find_span(&rows, "Animal").unwrap();
        assert_eq!(header.style.fg, Some(theme.accent));
        assert!(header.style.add_modifier.contains(Modifier::BOLD));

        let member = find_span(&rows, "+age").unwrap();
        assert_eq!(member.style.fg, Some(theme.fg));
        assert!(!member.style.add_modifier.contains(Modifier::BOLD));

        let divider = find_span(&rows, "────────").unwrap();
        // Row 2 interior horizontal rule is muted border role while outer perimeter is blue.
        assert!(rows[2]
            .iter()
            .any(|s| s.content.contains("────────") && s.style.fg == Some(theme.border)));
        let _ = divider;
    }

    #[test]
    fn nested_subgraph_never_shares_parent_color_and_inner_box_contrasts() {
        let theme = Theme::terminal_ansi();
        // Outer group -> middle group -> inner rect box.
        let diagram = MermaidDiagram {
            kind: Some("flowchart".into()),
            plain: vec![],
            styled: vec![
                vec![
                    span("┌", MermaidRole::Border),
                    span(" Outer ", MermaidRole::Text),
                    span("──────────┐", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("┌", MermaidRole::Border),
                    span(" Inner ", MermaidRole::Text),
                    span("──────┐", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("┌─────────┐", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                    span(" Payload ", MermaidRole::Text),
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("└─────────┘", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![
                    span("│", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("└─────────────┘", MermaidRole::Border),
                    span(" ", MermaidRole::None),
                    span("│", MermaidRole::Border),
                ],
                vec![span("└─────────────────┘", MermaidRole::Border)],
            ],
        };

        let rows = style_mermaid_lines(&diagram, &theme);
        let outer = find_span(&rows, "Outer").unwrap().style.fg;
        let inner = find_span(&rows, "Inner").unwrap().style.fg;
        let leaf = find_span(&rows, "┌─────────┐").unwrap().style.fg;
        assert_ne!(outer, inner);
        assert_ne!(inner, leaf);
    }
}
