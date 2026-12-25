use std::sync::OnceLock;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::highlighting::{
    HighlightIterator, HighlightState, Highlighter, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxSet};
use unicode_width::UnicodeWidthStr;

use crate::ui::text::{char_columns, path_in, sanitize_terminal_text, wrap_chars, wrap_hanging};
use crate::ui::theme::Theme as UiTheme;

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static CODE_THEME: OnceLock<Theme> = OnceLock::new();

pub fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// What has a color of its own in code, and which role of the theme that is. Later ones win over
/// earlier ones that fit as well.
const CODE_ROLES: &[(&str, &str)] = &[
    ("comment, punctuation.definition.comment", "muted"),
    ("string, markup.inserted", "green"),
    (
        "constant, support.constant, entity.other.attribute-name",
        "orange",
    ),
    ("constant.character.escape, variable.parameter", "cyan"),
    ("keyword, storage", "magenta"),
    ("keyword.operator", "fg_soft"),
    (
        "entity.name.function, support.function, variable.function",
        "blue",
    ),
    (
        "entity.name.type, entity.name.class, support.type, support.class, markup.changed",
        "yellow",
    ),
    ("entity.name.tag, markup.deleted, invalid", "red"),
    ("entity.name.section, markup.heading", "accent"),
    ("markup.underline.link", "cyan"),
];

/// `CODE_ROLES` for syntect. It only knows RGB, and a role can be a color of the terminal, so the red
/// part is the number of the role plus one. `code_color` turns that into the color.
fn code_theme() -> &'static Theme {
    let numbered = |at: usize| syntect::highlighting::Color {
        r: at as u8,
        g: 0,
        b: 0,
        a: 0xff,
    };
    CODE_THEME.get_or_init(|| {
        let scopes = CODE_ROLES
            .iter()
            .enumerate()
            .map(|(at, (scopes, _))| ThemeItem {
                scope: scopes.parse().expect("CODE_ROLES has valid scopes"),
                style: StyleModifier {
                    foreground: Some(numbered(at + 1)),
                    ..Default::default()
                },
            });
        Theme {
            settings: ThemeSettings {
                foreground: Some(numbered(0)),
                ..Default::default()
            },
            scopes: scopes.collect(),
            ..Default::default()
        }
    })
}

fn code_color(c: syntect::highlighting::Color, theme: &UiTheme) -> Color {
    let role = usize::from(c.r)
        .checked_sub(1)
        .and_then(|at| CODE_ROLES.get(at));
    role.and_then(|(_, role)| theme.color(role))
        .unwrap_or(theme.fg)
}

static CODE_HIGHLIGHT_CACHE: std::sync::Mutex<
    Option<std::collections::HashMap<(u64, u64, u64), std::sync::Arc<Vec<Line<'static>>>>>,
> = std::sync::Mutex::new(None);
const MAX_CODE_HIGHLIGHT_CACHE: usize = 256;

pub fn highlight_code_lines_with_theme(
    code: &str,
    lang: &str,
    ui_theme: &UiTheme,
) -> Vec<Line<'static>> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut ch = DefaultHasher::new();
    code.hash(&mut ch);
    let mut lh = DefaultHasher::new();
    lang.hash(&mut lh);
    let cache_key = (ch.finish(), lh.finish(), ui_theme.cache_key());
    if let Ok(guard) = CODE_HIGHLIGHT_CACHE.lock() {
        if let Some(hit) = guard.as_ref().and_then(|m| m.get(&cache_key)) {
            return (**hit).clone();
        }
    }
    let out = highlight_code(code, lang, ui_theme);
    if let Ok(mut guard) = CODE_HIGHLIGHT_CACHE.lock() {
        let map = guard.get_or_insert_with(std::collections::HashMap::new);
        if map.len() >= MAX_CODE_HIGHLIGHT_CACHE {
            map.clear();
        }
        map.insert(cache_key, std::sync::Arc::new(out.clone()));
    }
    out
}

/// Highlights code line by line, and can go on where it stopped.
#[derive(Clone)]
struct CodeState {
    parse: ParseState,
    highlight: HighlightState,
}

impl CodeState {
    fn highlighter() -> &'static Highlighter<'static> {
        static HIGHLIGHTER: OnceLock<Highlighter<'static>> = OnceLock::new();
        HIGHLIGHTER.get_or_init(|| Highlighter::new(code_theme()))
    }

    fn new(lang: &str) -> Self {
        let ss = syntax_set();
        let syntax = ss
            .find_syntax_by_token(lang)
            .or_else(|| ss.find_syntax_by_extension(lang))
            .unwrap_or_else(|| ss.find_syntax_plain_text());
        Self {
            parse: ParseState::new(syntax),
            highlight: HighlightState::new(Self::highlighter(), ScopeStack::new()),
        }
    }

    fn line(&mut self, line: &str, ui_theme: &UiTheme) -> Line<'static> {
        // Without its end, a line comment would go on in the next line.
        let line = format!("{line}\n");
        let ops = self.parse.parse_line(&line, syntax_set());
        let ops = ops.unwrap_or_default();
        let ranges = HighlightIterator::new(&mut self.highlight, &ops, &line, Self::highlighter());
        let spans = ranges.filter_map(|(style, text)| {
            let text = text.trim_end_matches('\n');
            let style = Style::default().fg(code_color(style.foreground, ui_theme));
            (!text.is_empty()).then(|| Span::styled(text.to_string(), style))
        });
        Line::from(spans.collect::<Vec<_>>())
    }
}

fn highlight_code(code: &str, lang: &str, ui_theme: &UiTheme) -> Vec<Line<'static>> {
    let mut state = CodeState::new(lang);
    let clean_code = sanitize_terminal_text(code);
    let mut out: Vec<_> = clean_code
        .lines()
        .map(|line| state.line(line, ui_theme))
        .collect();
    if out.is_empty() {
        out.push(Line::from(""));
    }
    out
}

/// The code block that is being written, up to its last line, which is not complete yet.
struct OpenBlock {
    lang: String,
    theme: u64,
    code: String,
    lines: Vec<Line<'static>>,
    /// After `code`.
    state: CodeState,
}

thread_local! {
    static OPEN_BLOCK: std::cell::RefCell<Option<OpenBlock>> = const { std::cell::RefCell::new(None) };
}

/// `highlight_code` for a block that grows with every word. Only looks at what is new.
fn highlight_open_block(code: &str, lang: &str, ui_theme: &UiTheme) -> Vec<Line<'static>> {
    let theme = ui_theme.cache_key();
    let last_start = code
        .trim_end_matches('\n')
        .rfind('\n')
        .map_or(0, |at| at + 1);
    let (complete, last) = code.split_at(last_start);
    OPEN_BLOCK.with_borrow_mut(|open| {
        let is_same = |b: &OpenBlock| {
            b.theme == theme && b.lang == lang && complete.starts_with(b.code.as_str())
        };
        if !open.as_ref().is_some_and(is_same) {
            *open = None;
        }
        let block = open.get_or_insert_with(|| OpenBlock {
            lang: lang.into(),
            theme,
            code: String::new(),
            lines: Vec::new(),
            state: CodeState::new(lang),
        });
        for line in complete[block.code.len()..].lines() {
            block.lines.push(block.state.line(line, ui_theme));
        }
        block.code.push_str(&complete[block.code.len()..]);
        let mut lines = block.lines.clone();
        let mut state = block.state.clone();
        lines.extend(last.lines().map(|line| state.line(line, ui_theme)));
        lines
    })
}

pub fn render_diff_line_with_theme(line: &str, theme: &UiTheme) -> Line<'static> {
    let clean = sanitize_terminal_text(line);
    if clean.starts_with("+++") || clean.starts_with("---") || clean.starts_with("diff ") {
        Line::from(Span::styled(
            clean,
            Style::default()
                .fg(theme.yellow)
                .add_modifier(Modifier::BOLD),
        ))
    } else if clean.starts_with("@@") {
        Line::from(Span::styled(clean, Style::default().fg(theme.cyan)))
    } else if clean.starts_with('+') {
        Line::from(Span::styled(clean, Style::default().fg(theme.green)))
    } else if clean.starts_with('-') {
        Line::from(Span::styled(clean, Style::default().fg(theme.red)))
    } else {
        Line::from(Span::styled(clean, Style::default().fg(theme.fg_soft)))
    }
}

/// The same for a line of an edit in the session: its file is named as seen from `cwd`.
pub fn render_diff_line_in(line: &str, cwd: &str, theme: &UiTheme) -> Line<'static> {
    let head = ["--- ", "+++ "].into_iter().find(|h| line.starts_with(h));
    match head.map(|head| (head, path_in(&line[head.len()..], cwd))) {
        Some((head, path)) => render_diff_line_with_theme(&format!("{head}{path}"), theme),
        None => render_diff_line_with_theme(line, theme),
    }
}

/// Extract native single-line `⟦media:<slot_id>⟧`, legacy multi-row `⟦media:<slot_id>:<row>⟧` /
/// `⟦media:ctrl:<slot_id>⟧`, or legacy `⟦syw:<slot_id>:<row>⟧` / `⟦syw:ctrl:<slot_id>⟧` markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SywMarker {
    Slot { slot_id: u32 },
    Row { slot_id: u32, row: usize },
    Ctrl { slot_id: u32 },
}

impl SywMarker {
    pub fn slot_id(&self) -> u32 {
        match self {
            Self::Slot { slot_id } | Self::Row { slot_id, .. } | Self::Ctrl { slot_id } => *slot_id,
        }
    }
}

pub fn parse_syw_marker(line: &str) -> Option<SywMarker> {
    let trimmed = line.trim();
    let inner = trimmed
        .strip_prefix("⟦media:")
        .or_else(|| trimmed.strip_prefix("⟦syw:"))?
        .strip_suffix("⟧")?;
    if let Some(id_str) = inner.strip_prefix("ctrl:") {
        let slot_id = id_str.parse::<u32>().ok()?;
        return Some(SywMarker::Ctrl { slot_id });
    }
    if let Some((id_str, row_str)) = inner.split_once(':') {
        let slot_id = id_str.parse::<u32>().ok()?;
        let row = row_str.parse::<usize>().ok()?;
        return Some(SywMarker::Row { slot_id, row });
    }
    let slot_id = inner.parse::<u32>().ok()?;
    Some(SywMarker::Slot { slot_id })
}

/// Extract an internal timeline Mermaid fence marker `⟦mermaid_b64:<b64>⟧`.
pub fn parse_mermaid_marker(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let b64 = trimmed.strip_prefix("⟦mermaid_b64:")?.strip_suffix("⟧")?;
    let bytes = B64.decode(b64).ok()?;
    String::from_utf8(bytes).ok()
}

/// Extract markdown image destination from `![alt](path)`, `![alt](<path>)`, or `![alt](path "title")`.
pub fn parse_markdown_image(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("![")?;
    let (alt, after_alt) = rest.split_once("](")?;
    let inner = after_alt.strip_suffix(')')?.trim();
    if inner.is_empty() {
        return None;
    }
    let path = if let Some(after_lt) = inner.strip_prefix('<') {
        after_lt.split_once('>').map(|(p, _)| p).unwrap_or(inner)
    } else if let Some(q) = inner.find(" \"").or_else(|| inner.find(" '")) {
        &inner[..q]
    } else {
        inner
    }
    .trim();
    if path.is_empty() {
        return None;
    }
    Some((alt.to_string(), path.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkSpan {
    /// Start display column (inclusive) within the line.
    pub col_start: u16,
    /// End display column (exclusive) within the line.
    pub col_end: u16,
    /// Link destination (URL or file path/URI).
    pub target: String,
}

#[derive(Debug, Clone)]
pub struct RichLine {
    pub line: Line<'static>,
    pub links: Vec<LinkSpan>,
}

impl RichLine {
    pub fn plain(line: Line<'static>) -> Self {
        Self {
            line,
            links: Vec::new(),
        }
    }
}

pub(crate) fn prefix_rich_line(mut prefix: Vec<Span<'static>>, mut rich: RichLine) -> RichLine {
    let shift = spans_width(&prefix).min(u16::MAX as usize) as u16;
    if shift > 0 {
        for link in &mut rich.links {
            link.col_start = link.col_start.saturating_add(shift);
            link.col_end = link.col_end.saturating_add(shift);
        }
    }
    prefix.extend(rich.line.spans);
    RichLine {
        line: Line::from(prefix),
        links: rich.links,
    }
}

fn starts_with_ignore_ascii_case(chars: &[char], pat: &str) -> bool {
    let mut it = pat.chars();
    for &c in chars {
        match it.next() {
            Some(p) => {
                if !c.eq_ignore_ascii_case(&p) {
                    return false;
                }
            }
            None => return true,
        }
    }
    it.next().is_none()
}

fn parse_markdown_link_at(chars: &[char], start: usize) -> Option<(String, String, usize)> {
    if chars.get(start) != Some(&'[') || (start > 0 && chars[start - 1] == '!') {
        return None;
    }
    let mut j = start + 1;
    let mut bracket_depth = 1usize;
    let mut in_code = false;
    let mut b_end = None;
    while j < chars.len() {
        let c = chars[j];
        if c == '`' {
            if in_code {
                in_code = false;
            } else if chars[j + 1..].contains(&'`') {
                in_code = true;
            }
            j += 1;
            continue;
        }
        if !in_code {
            if c == '[' {
                bracket_depth += 1;
            } else if c == ']' {
                bracket_depth -= 1;
                if bracket_depth == 0 {
                    b_end = Some(j);
                    break;
                }
            }
        }
        j += 1;
    }
    let b_end = b_end?;
    if b_end + 1 >= chars.len() || chars[b_end + 1] != '(' {
        return None;
    }
    let mut k = b_end + 2;
    while k < chars.len() && chars[k] == ' ' {
        k += 1;
    }
    if k >= chars.len() {
        return None;
    }
    let (target, close_paren) = if chars[k] == '<' {
        let gt = chars[k + 1..].iter().position(|&c| c == '>')? + k + 1;
        let inner: String = chars[k + 1..gt].iter().collect();
        let cp = chars[gt + 1..].iter().position(|&c| c == ')')? + gt + 1;
        (inner.trim().to_string(), cp)
    } else {
        let mut p_depth = 1usize;
        let mut p = k;
        let mut cp = None;
        while p < chars.len() {
            match chars[p] {
                '(' => p_depth += 1,
                ')' => {
                    p_depth -= 1;
                    if p_depth == 0 {
                        cp = Some(p);
                        break;
                    }
                }
                _ => {}
            }
            p += 1;
        }
        let cp = cp?;
        let raw: String = chars[k..cp].iter().collect();
        let trimmed = raw.trim();
        let dest = if let Some(q) = trimmed.find(" \"").or_else(|| trimmed.find(" '")) {
            trimmed[..q].trim()
        } else {
            trimmed
        };
        (dest.to_string(), cp)
    };
    let raw_label: String = chars[start + 1..b_end].iter().collect();
    if raw_label.trim().is_empty() || target.is_empty() {
        return None;
    }
    let display_label = if raw_label.starts_with('`')
        && raw_label.ends_with('`')
        && raw_label.len() > 2
        && !raw_label[1..raw_label.len() - 1].contains('`')
    {
        raw_label[1..raw_label.len() - 1].to_string()
    } else {
        raw_label
    };
    Some((display_label, target, close_paren + 1))
}

fn parse_bare_url_at(chars: &[char], start: usize) -> Option<(String, String, usize)> {
    if start >= chars.len() {
        return None;
    }
    // Angle-bracket autolink: <https://...>, <http://...>, <file://...>, <mailto:...>
    if chars[start] == '<' {
        let gt_rel = chars[start + 1..].iter().position(|&c| c == '>')?;
        if gt_rel > 0 {
            let slice = &chars[start + 1..start + 1 + gt_rel];
            if slice
                .iter()
                .all(|c| !c.is_whitespace() && (*c as u32) >= 0x20)
            {
                let scheme_len = if starts_with_ignore_ascii_case(slice, "https://") {
                    Some(8)
                } else if starts_with_ignore_ascii_case(slice, "http://")
                    || starts_with_ignore_ascii_case(slice, "file://")
                    || starts_with_ignore_ascii_case(slice, "mailto:")
                {
                    Some(7)
                } else {
                    None
                };
                if let Some(slen) = scheme_len {
                    if slice.len() > slen {
                        let url: String = slice.iter().collect();
                        return Some((url.clone(), url, start + 2 + gt_rel));
                    }
                }
            }
        }
        return None;
    }

    if start > 0 && (chars[start - 1].is_ascii_alphanumeric() || chars[start - 1] == '_') {
        return None;
    }
    let rest = &chars[start..];
    let scheme_len = if starts_with_ignore_ascii_case(rest, "https://") {
        8
    } else if starts_with_ignore_ascii_case(rest, "http://")
        || starts_with_ignore_ascii_case(rest, "file://")
    {
        7
    } else {
        return None;
    };

    let mut j = start + scheme_len;
    while j < chars.len()
        && !chars[j].is_whitespace()
        && !matches!(chars[j], '<' | '>' | '"' | '\'' | '`')
    {
        j += 1;
    }
    let mut url: String = chars[start..j].iter().collect();
    while let Some(last) = url.chars().last() {
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' => true,
            ')' => {
                url.chars().filter(|&c| c == ')').count()
                    > url.chars().filter(|&c| c == '(').count()
            }
            ']' => {
                url.chars().filter(|&c| c == ']').count()
                    > url.chars().filter(|&c| c == '[').count()
            }
            '}' => {
                url.chars().filter(|&c| c == '}').count()
                    > url.chars().filter(|&c| c == '{').count()
            }
            _ => false,
        };
        if strip {
            url.pop();
        } else {
            break;
        }
    }
    let char_len = url.chars().count();
    if char_len <= scheme_len {
        return None;
    }
    Some((url.clone(), url, start + char_len))
}

fn render_inline_rich(
    text: &str,
    base: Style,
    theme: &UiTheme,
    depth: u8,
) -> Vec<(Span<'static>, Option<String>)> {
    let mut spans: Vec<(Span<'static>, Option<String>)> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut buf = String::new();

    let flush =
        |buf: &mut String, spans: &mut Vec<(Span<'static>, Option<String>)>, style: Style| {
            if !buf.is_empty() {
                spans.push((Span::styled(std::mem::take(buf), style), None));
            }
        };

    while i < chars.len() {
        // Inline code: `...`
        if chars[i] == '`' {
            if let Some(end) = chars[i + 1..].iter().position(|&c| c == '`') {
                flush(&mut buf, &mut spans, base);
                let code: String = chars[i + 1..i + 1 + end].iter().collect();
                spans.push((
                    Span::styled(code, base.fg(theme.green).bg(theme.surface_alt)),
                    None,
                ));
                i = i + 2 + end;
                continue;
            }
        }
        // Bold: **...**
        if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '*' {
            if let Some(end) = (i + 2..chars.len().saturating_sub(1))
                .find(|&j| chars[j] == '*' && chars[j + 1] == '*')
            {
                flush(&mut buf, &mut spans, base);
                let inner: String = chars[i + 2..end].iter().collect();
                let bold = base.add_modifier(Modifier::BOLD);
                if depth < 4 {
                    spans.extend(render_inline_rich(&inner, bold, theme, depth + 1));
                } else {
                    spans.push((Span::styled(inner, bold), None));
                }
                i = end + 2;
                continue;
            }
        }
        // Strikethrough: ~~...~~
        if chars[i] == '~' && i + 1 < chars.len() && chars[i + 1] == '~' {
            if let Some(end) = (i + 2..chars.len().saturating_sub(1))
                .find(|&j| chars[j] == '~' && chars[j + 1] == '~')
            {
                flush(&mut buf, &mut spans, base);
                let inner: String = chars[i + 2..end].iter().collect();
                let strike = base.add_modifier(Modifier::CROSSED_OUT);
                if depth < 4 {
                    spans.extend(render_inline_rich(&inner, strike, theme, depth + 1));
                } else {
                    spans.push((Span::styled(inner, strike), None));
                }
                i = end + 2;
                continue;
            }
        }
        // Italic: *...*
        if chars[i] == '*' {
            if let Some(end) = chars[i + 1..].iter().position(|&c| c == '*') {
                if end > 0 {
                    flush(&mut buf, &mut spans, base);
                    let inner: String = chars[i + 1..i + 1 + end].iter().collect();
                    let italic = base.add_modifier(Modifier::ITALIC);
                    if depth < 4 {
                        spans.extend(render_inline_rich(&inner, italic, theme, depth + 1));
                    } else {
                        spans.push((Span::styled(inner, italic), None));
                    }
                    i = i + 2 + end;
                    continue;
                }
            }
        }
        // Link: [label](url) — skip image syntax ![alt](path)
        if let Some((label, target, next_i)) = parse_markdown_link_at(&chars, i) {
            flush(&mut buf, &mut spans, base);
            spans.push((
                Span::styled(
                    label,
                    base.fg(theme.link_color())
                        .add_modifier(Modifier::UNDERLINED),
                ),
                Some(target),
            ));
            i = next_i;
            continue;
        }
        // Angle-bracket autolink or bare URL
        if let Some((display, target, next_i)) = parse_bare_url_at(&chars, i) {
            flush(&mut buf, &mut spans, base);
            spans.push((
                Span::styled(
                    display,
                    base.fg(theme.link_color())
                        .add_modifier(Modifier::UNDERLINED),
                ),
                Some(target),
            ));
            i = next_i;
            continue;
        }
        buf.push(chars[i]);
        i += 1;
    }
    flush(&mut buf, &mut spans, base);
    spans
}

pub(crate) fn render_plain_with_links(text: &str, base: Style, theme: &UiTheme) -> RichLine {
    let mut spans: Vec<(Span<'static>, Option<String>)> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut buf = String::new();
    while i < chars.len() {
        if let Some((display, target, next_i)) = parse_bare_url_at(&chars, i) {
            if !buf.is_empty() {
                spans.push((Span::styled(std::mem::take(&mut buf), base), None));
            }
            spans.push((
                Span::styled(
                    display,
                    base.fg(theme.link_color())
                        .add_modifier(Modifier::UNDERLINED),
                ),
                Some(target),
            ));
            i = next_i;
            continue;
        }
        buf.push(chars[i]);
        i += 1;
    }
    if !buf.is_empty() {
        spans.push((Span::styled(buf, base), None));
    }
    rich_spans_to_line(spans)
}

fn rich_spans_to_line(spans: Vec<(Span<'static>, Option<String>)>) -> RichLine {
    let mut out_spans = Vec::with_capacity(spans.len());
    let mut links: Vec<LinkSpan> = Vec::new();
    let mut col = 0u16;
    for (sp, target) in spans {
        let w = sp.content.as_ref().width().min(u16::MAX as usize) as u16;
        let end = col.saturating_add(w);
        if let Some(t) = target {
            if end > col {
                if let Some(prev) = links.last_mut() {
                    if prev.col_end == col && prev.target == t {
                        prev.col_end = end;
                    } else {
                        links.push(LinkSpan {
                            col_start: col,
                            col_end: end,
                            target: t,
                        });
                    }
                } else {
                    links.push(LinkSpan {
                        col_start: col,
                        col_end: end,
                        target: t,
                    });
                }
            }
        }
        out_spans.push(sp);
        col = end;
    }
    RichLine {
        line: Line::from(out_spans),
        links,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableAlign {
    Left,
    Center,
    Right,
}

fn split_table_cells(line: &str) -> Vec<String> {
    let mut s = line.trim();
    if let Some(rest) = s.strip_prefix('|') {
        s = rest;
    }
    if let Some(rest) = s.strip_suffix('|') {
        // Keep trailing pipe if escaped (`\|`).
        let backslashes = rest.chars().rev().take_while(|&c| c == '\\').count();
        if backslashes % 2 == 0 {
            s = rest;
        }
    }
    let chars: Vec<char> = s.chars().collect();
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut in_code = false;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            let mut bs = 1usize;
            while i + bs < chars.len() && chars[i + bs] == '\\' {
                bs += 1;
            }
            if i + bs < chars.len() && chars[i + bs] == '|' {
                // Emit floor(bs/2) backslashes; odd count escapes the pipe.
                for _ in 0..(bs / 2) {
                    cur.push('\\');
                }
                if bs % 2 == 1 {
                    cur.push('|');
                    i += bs + 1;
                    continue;
                }
                i += bs;
                continue;
            }
            for _ in 0..bs {
                cur.push('\\');
            }
            i += bs;
            continue;
        }
        if c == '`' {
            if in_code {
                in_code = false;
            } else if chars[i + 1..].contains(&'`') {
                in_code = true;
            }
            cur.push(c);
            i += 1;
            continue;
        }
        if c == '|' && !in_code {
            cells.push(cur.trim().to_string());
            cur.clear();
            i += 1;
            continue;
        }
        cur.push(c);
        i += 1;
    }
    cells.push(cur.trim().to_string());
    cells
}

fn parse_table_delimiter(line: &str) -> Option<Vec<TableAlign>> {
    if !line.contains('|') {
        return None;
    }
    let cells = split_table_cells(line);
    if cells.len() < 2 {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for cell in cells {
        let t = cell.trim();
        if t.is_empty() {
            return None;
        }
        let left = t.starts_with(':');
        let right = t.ends_with(':');
        let inner = t.strip_prefix(':').unwrap_or(t);
        let inner = inner.strip_suffix(':').unwrap_or(inner);
        if inner.is_empty() || !inner.chars().all(|c| c == '-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => TableAlign::Center,
            (false, true) => TableAlign::Right,
            _ => TableAlign::Left,
        });
    }
    Some(aligns)
}

fn spans_width(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|s| s.content.as_ref().width()).sum()
}

fn rich_chars_to_line(
    chars: Vec<(char, usize, (Style, Option<usize>))>,
    targets: &[String],
) -> RichLine {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut links: Vec<LinkSpan> = Vec::new();
    let mut buf = String::new();
    let mut cur_style: Option<Style> = None;
    let mut col = 0u16;
    let mut active_link: Option<(usize, u16)> = None;

    for (ch, width, (st, link_idx)) in chars {
        if cur_style == Some(st) {
            buf.push(ch);
        } else {
            if let Some(prev) = cur_style {
                spans.push(Span::styled(std::mem::take(&mut buf), prev));
            }
            cur_style = Some(st);
            buf.push(ch);
        }

        let cw = width as u16;
        match (active_link, link_idx) {
            (Some((ai, a_start)), Some(ni)) if ai == ni => {
                active_link = Some((ai, a_start));
            }
            (Some((ai, a_start)), next) => {
                if col > a_start {
                    links.push(LinkSpan {
                        col_start: a_start,
                        col_end: col,
                        target: targets[ai].clone(),
                    });
                }
                active_link = next.map(|ni| (ni, col));
            }
            (None, Some(ni)) => {
                active_link = Some((ni, col));
            }
            (None, None) => {}
        }
        col = col.saturating_add(cw);
    }
    if let Some(prev) = cur_style {
        if !buf.is_empty() {
            spans.push(Span::styled(buf, prev));
        }
    }
    if let Some((ai, a_start)) = active_link {
        if col > a_start {
            links.push(LinkSpan {
                col_start: a_start,
                col_end: col,
                target: targets[ai].clone(),
            });
        }
    }
    RichLine {
        line: Line::from(spans),
        links,
    }
}

/// Wraps with a hanging indent.
pub(crate) fn wrap_rich_line(rich: RichLine, max_width: usize) -> Vec<RichLine> {
    if rich.links.is_empty() {
        return wrap_hanging(rich.line.spans, max_width)
            .into_iter()
            .map(|spans| RichLine::plain(Line::from(spans)))
            .collect();
    }
    let targets: Vec<String> = rich.links.iter().map(|l| l.target.clone()).collect();
    let mut flat = Vec::new();
    let mut col = 0;
    let mut last_link: Option<usize> = None;
    for span in rich.line.spans {
        for (_, ch, width) in char_columns(&span.content) {
            let link = if width == 0 {
                last_link
            } else {
                let found = rich
                    .links
                    .iter()
                    .position(|l| (l.col_start as usize..l.col_end as usize).contains(&col));
                last_link = found;
                found
            };
            flat.push((ch, width, (span.style, link)));
            col += width;
        }
    }
    wrap_chars(flat, max_width, true)
        .into_iter()
        .map(|line| rich_chars_to_line(line, &targets))
        .collect()
}

fn wrap_rich_spans(spans: Vec<(Span<'static>, Option<String>)>, max_width: usize) -> Vec<RichLine> {
    wrap_rich_line(rich_spans_to_line(spans), max_width)
}

fn align_rich_cell(mut rich: RichLine, col_w: usize, align: TableAlign) -> RichLine {
    let w = spans_width(&rich.line.spans);
    let pad = col_w.saturating_sub(w);
    if pad == 0 {
        return rich;
    }
    match align {
        TableAlign::Left => {
            rich.line.spans.push(Span::raw(" ".repeat(pad)));
            rich
        }
        TableAlign::Right => prefix_rich_line(vec![Span::raw(" ".repeat(pad))], rich),
        TableAlign::Center => {
            let left = pad / 2;
            let right = pad - left;
            let mut out = if left > 0 {
                prefix_rich_line(vec![Span::raw(" ".repeat(left))], rich)
            } else {
                rich
            };
            if right > 0 {
                out.line.spans.push(Span::raw(" ".repeat(right)));
            }
            out
        }
    }
}

fn render_table(
    header_cells: &[String],
    aligns: &[TableAlign],
    body_rows: &[Vec<String>],
    base: Style,
    max_width: Option<usize>,
    theme: &UiTheme,
) -> Vec<RichLine> {
    let ncols = header_cells.len().max(aligns.len());
    let border_style = Style::default().fg(theme.border);
    let header_style = Style::default()
        .fg(theme.orange)
        .add_modifier(Modifier::BOLD);

    let pad_row = |row: &[String]| -> Vec<String> {
        let mut out = Vec::with_capacity(ncols);
        for c in 0..ncols {
            out.push(row.get(c).cloned().unwrap_or_default());
        }
        out
    };
    let h_cells = pad_row(header_cells);
    let h_spans: Vec<Vec<(Span<'static>, Option<String>)>> = h_cells
        .iter()
        .map(|cell| render_inline_rich(cell, header_style, theme, 0))
        .collect();
    let b_spans: Vec<Vec<Vec<(Span<'static>, Option<String>)>>> = body_rows
        .iter()
        .map(|row| {
            pad_row(row)
                .iter()
                .map(|cell| render_inline_rich(cell, base, theme, 0))
                .collect()
        })
        .collect();
    let rich_cell_width = |cell: &[(Span<'static>, Option<String>)]| -> usize {
        cell.iter().map(|(s, _)| s.content.as_ref().width()).sum()
    };

    let avail = max_width.unwrap_or(100).max(1);
    // Ultra-narrow fallback: stacked compact cards so borders never crush cells.
    if (ncols >= 4 && avail < ncols * 6 + 1) || avail < ncols * 4 + 1 {
        let mut out = Vec::new();
        if b_spans.is_empty() {
            let mut head = Vec::new();
            for (c, hs) in h_spans.iter().enumerate() {
                if c > 0 {
                    head.push((Span::styled(" · ", Style::default().fg(theme.border)), None));
                }
                head.extend(hs.clone());
            }
            out.extend(wrap_rich_spans(head, avail));
            return out;
        }
        for (ri, row) in b_spans.iter().enumerate() {
            if ri > 0 {
                out.push(RichLine::plain(Line::from("")));
            }
            let mut head = vec![(Span::styled("▸ ", Style::default().fg(theme.orange)), None)];
            head.extend(row[0].clone());
            out.extend(wrap_rich_spans(head, avail));
            for c in 1..ncols {
                if row[c].iter().all(|(s, _)| s.content.trim().is_empty()) {
                    continue;
                }
                let mut line = vec![(Span::raw("  "), None)];
                for (hs, _) in &h_spans[c] {
                    line.push((
                        Span::styled(hs.content.clone(), hs.style.fg(theme.muted)),
                        None,
                    ));
                }
                line.push((Span::styled(": ", Style::default().fg(theme.muted)), None));
                line.extend(row[c].clone());
                out.extend(wrap_rich_spans(line, avail));
            }
        }
        return out;
    }

    let overhead = 3 * ncols + 1;
    let mut widths: Vec<usize> = (0..ncols)
        .map(|c| {
            let hw = rich_cell_width(&h_spans[c]);
            let bw = b_spans
                .iter()
                .map(|r| rich_cell_width(&r[c]))
                .max()
                .unwrap_or(0);
            hw.max(bw).max(3)
        })
        .collect();
    let budget = avail.saturating_sub(overhead).max(ncols);
    let min_col = (budget / ncols).clamp(1, 4);
    while widths.iter().sum::<usize>() > budget {
        let widest = (0..ncols)
            .filter(|&i| widths[i] > min_col)
            .max_by_key(|&i| widths[i]);
        if let Some(idx) = widest {
            widths[idx] -= 1;
        } else if let Some(idx) = (0..ncols)
            .filter(|&i| widths[i] > 1)
            .max_by_key(|&i| widths[i])
        {
            widths[idx] -= 1;
        } else {
            break;
        }
    }

    let make_border = |left: &str, mid: &str, right: &str| -> RichLine {
        let mut s = String::new();
        s.push_str(left);
        for (c, &w) in widths.iter().enumerate() {
            if c > 0 {
                s.push_str(mid);
            }
            s.push_str(&"─".repeat(w + 2));
        }
        s.push_str(right);
        RichLine::plain(Line::from(Span::styled(s, border_style)))
    };

    let render_row = |cells: &[Vec<(Span<'static>, Option<String>)>]| -> Vec<RichLine> {
        let wrapped_cols: Vec<Vec<RichLine>> = (0..ncols)
            .map(|c| wrap_rich_spans(cells[c].clone(), widths[c]))
            .collect();
        let row_h = wrapped_cols.iter().map(|col| col.len()).max().unwrap_or(1);
        let mut row_lines = Vec::with_capacity(row_h);
        for rline in 0..row_h {
            let mut spans = Vec::new();
            let mut links = Vec::new();
            spans.push(Span::styled("│ ", border_style));
            let mut col_off = 2u16;
            for c in 0..ncols {
                if c > 0 {
                    spans.push(Span::styled(" │ ", border_style));
                    col_off = col_off.saturating_add(3);
                }
                let cell_rich = wrapped_cols[c]
                    .get(rline)
                    .cloned()
                    .unwrap_or_else(|| RichLine::plain(Line::from("")));
                let align = aligns.get(c).copied().unwrap_or(TableAlign::Left);
                let aligned = align_rich_cell(cell_rich, widths[c], align);
                for mut lk in aligned.links {
                    lk.col_start = lk.col_start.saturating_add(col_off);
                    lk.col_end = lk.col_end.saturating_add(col_off);
                    links.push(lk);
                }
                let cw = spans_width(&aligned.line.spans).min(u16::MAX as usize) as u16;
                spans.extend(aligned.line.spans);
                col_off = col_off.saturating_add(cw);
            }
            spans.push(Span::styled(" │", border_style));
            row_lines.push(RichLine {
                line: Line::from(spans),
                links,
            });
        }
        row_lines
    };

    let wrapped_body: Vec<Vec<RichLine>> = b_spans.iter().map(|r| render_row(r)).collect();
    let multi_line_body = wrapped_body.iter().any(|r| r.len() > 1);

    let mut out = Vec::new();
    out.push(make_border("┌", "┬", "┐"));
    out.extend(render_row(&h_spans));
    if !wrapped_body.is_empty() {
        out.push(make_border("├", "┼", "┤"));
        for (ri, rlines) in wrapped_body.into_iter().enumerate() {
            if ri > 0 && multi_line_body {
                out.push(make_border("├", "┼", "┤"));
            }
            out.extend(rlines);
        }
    }
    out.push(make_border("└", "┴", "┘"));
    out
}

#[cfg(test)]
pub fn render_markdown(md: &str, base_fg: Color) -> Vec<Line<'static>> {
    render_markdown_with_width(md, base_fg, None)
}

#[cfg(test)]
pub fn render_markdown_with_width(
    md: &str,
    base_fg: Color,
    max_width: Option<usize>,
) -> Vec<Line<'static>> {
    let mut t = UiTheme::terminal_ansi();
    t.fg = base_fg;
    render_markdown_with_theme(md, max_width, &t)
}

pub fn render_markdown_with_theme(
    md: &str,
    max_width: Option<usize>,
    theme: &UiTheme,
) -> Vec<Line<'static>> {
    render_markdown_inner(md, max_width, theme, false)
        .into_iter()
        .map(|r| r.line)
        .collect()
}

pub fn render_markdown_with_theme_rich(
    md: &str,
    max_width: Option<usize>,
    theme: &UiTheme,
) -> Vec<RichLine> {
    render_markdown_inner(md, max_width, theme, false)
}

#[cfg(test)]
pub fn render_markdown_for_timeline(
    md: &str,
    max_width: Option<usize>,
    theme: &UiTheme,
) -> Vec<Line<'static>> {
    render_markdown_inner(md, max_width, theme, true)
        .into_iter()
        .map(|r| r.line)
        .collect()
}

pub fn render_markdown_for_timeline_rich(
    md: &str,
    max_width: Option<usize>,
    theme: &UiTheme,
) -> Vec<RichLine> {
    render_markdown_inner(md, max_width, theme, true)
}

fn render_markdown_inner(
    md: &str,
    max_width: Option<usize>,
    theme: &UiTheme,
    emit_mermaid_markers: bool,
) -> Vec<RichLine> {
    let sanitized = sanitize_terminal_text(md);
    let base = Style::default().fg(theme.fg);
    let mut lines: Vec<RichLine> = Vec::new();
    // The fence character (` or ~) and count that opened the code block we are in.
    let mut fence: Option<(char, usize)> = None;
    let mut fence_lang = String::new();
    let mut fence_buf = String::new();
    let raw_lines: Vec<&str> = sanitized.lines().collect();
    let mut idx = 0usize;

    while idx < raw_lines.len() {
        let raw_line = raw_lines[idx];
        // CommonMark §4.5: fenced code blocks may be indented at most 3 spaces.
        let leading_spaces = raw_line.bytes().take_while(|&b| b == b' ').count();
        let trimmed = &raw_line[leading_spaces..];
        let fence_ch = trimmed.as_bytes().first().copied().map(char::from);
        let fence_len = match fence_ch {
            Some('`') => trimmed.bytes().take_while(|&b| b == b'`').count(),
            Some('~') => trimmed.bytes().take_while(|&b| b == b'~').count(),
            _ => 0,
        };
        let info = if fence_len > 0 {
            trimmed[fence_len..].trim()
        } else {
            ""
        };
        let is_fence = leading_spaces <= 3
            && match fence {
                // Closing fence must use the same fence character, be at least as long, and have no info string.
                Some((open_ch, open_len)) => {
                    fence_ch == Some(open_ch) && fence_len >= open_len && info.is_empty()
                }
                // Backtick info strings may not contain backticks (prevents inline ```code``` opening a block).
                None => {
                    fence_len >= 3
                        && matches!(fence_ch, Some('`' | '~'))
                        && (fence_ch != Some('`') || !info.contains('`'))
                }
            };
        if is_fence {
            if fence.is_some() {
                if emit_mermaid_markers
                    && fence_lang.eq_ignore_ascii_case("mermaid")
                    && !fence_buf.trim().is_empty()
                {
                    let encoded = B64.encode(fence_buf.trim_end().as_bytes());
                    lines.push(RichLine::plain(Line::from(Span::raw(format!(
                        "⟦mermaid_b64:{encoded}⟧"
                    )))));
                } else {
                    lines.push(RichLine::plain(Line::from(Span::styled(
                        format!(
                            "┌─ {lang} ",
                            lang = if fence_lang.is_empty() {
                                "code"
                            } else {
                                &fence_lang
                            }
                        ),
                        Style::default().fg(theme.muted),
                    ))));
                    if fence_lang.eq_ignore_ascii_case("diff")
                        || fence_lang.eq_ignore_ascii_case("patch")
                    {
                        for dl in fence_buf.lines() {
                            lines.push(RichLine::plain(render_diff_line_with_theme(dl, theme)));
                        }
                    } else {
                        lines.extend(
                            highlight_code_lines_with_theme(&fence_buf, &fence_lang, theme)
                                .into_iter()
                                .map(RichLine::plain),
                        );
                    }
                    lines.push(RichLine::plain(Line::from(Span::styled(
                        "└─",
                        Style::default().fg(theme.muted),
                    ))));
                }
                fence = None;
                fence_lang.clear();
                fence_buf.clear();
            } else {
                fence = Some((fence_ch.unwrap_or('`'), fence_len));
                fence_lang = info.split_whitespace().next().unwrap_or("").to_string();
                fence_buf.clear();
            }
            idx += 1;
            continue;
        }
        if fence.is_some() {
            fence_buf.push_str(raw_line);
            fence_buf.push('\n');
            idx += 1;
            continue;
        }

        if let Some(marker) = parse_syw_marker(raw_line) {
            match marker {
                SywMarker::Slot { slot_id } => {
                    lines.push(RichLine::plain(Line::from(Span::styled(
                        format!("⟦media:{slot_id}⟧"),
                        Style::default().fg(theme.cyan),
                    ))));
                }
                SywMarker::Row { slot_id, row } => {
                    lines.push(RichLine::plain(Line::from(Span::styled(
                        format!("⟦media:{slot_id}:{row:02}⟧"),
                        Style::default().fg(theme.cyan),
                    ))));
                }
                SywMarker::Ctrl { slot_id } => {
                    lines.push(RichLine::plain(Line::from(Span::styled(
                        format!("⟦media:ctrl:{slot_id}⟧"),
                        Style::default().fg(theme.yellow),
                    ))));
                }
            }
            idx += 1;
            continue;
        }

        if parse_markdown_image(raw_line).is_some() {
            lines.push(RichLine::plain(Line::from(Span::raw(
                raw_line.trim().to_string(),
            ))));
            idx += 1;
            continue;
        }

        // GFM pipe table: header row followed by delimiter row (`|:--|--:|`).
        if idx + 1 < raw_lines.len() && raw_line.contains('|') {
            if let Some(aligns) = parse_table_delimiter(raw_lines[idx + 1]) {
                let header_cells = split_table_cells(raw_line);
                if header_cells.len() >= 2 {
                    let mut body_rows = Vec::new();
                    let mut r = idx + 2;
                    while r < raw_lines.len() {
                        let row_line = raw_lines[r];
                        let rt = row_line.trim_start();
                        if rt.is_empty()
                            || rt.starts_with("```")
                            || rt.starts_with('#')
                            || !row_line.contains('|')
                            || parse_syw_marker(row_line).is_some()
                            || parse_markdown_image(row_line).is_some()
                        {
                            break;
                        }
                        body_rows.push(split_table_cells(row_line));
                        r += 1;
                    }
                    lines.extend(render_table(
                        &header_cells,
                        &aligns,
                        &body_rows,
                        base,
                        max_width,
                        theme,
                    ));
                    idx = r;
                    continue;
                }
            }
        }

        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            lines.push(RichLine::plain(Line::from(Span::styled(
                "────────────────────────────────────────",
                Style::default().fg(theme.border),
            ))));
            idx += 1;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("# ") {
            let st = Style::default()
                .fg(theme.magenta)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
            lines.push(rich_spans_to_line(render_inline_rich(rest, st, theme, 0)));
        } else if let Some(rest) = trimmed.strip_prefix("## ") {
            let st = Style::default()
                .fg(theme.orange)
                .add_modifier(Modifier::BOLD);
            lines.push(rich_spans_to_line(render_inline_rich(rest, st, theme, 0)));
        } else if let Some(rest) = trimmed.strip_prefix("### ") {
            let st = Style::default().fg(theme.cyan).add_modifier(Modifier::BOLD);
            lines.push(rich_spans_to_line(render_inline_rich(rest, st, theme, 0)));
        } else if let Some(rest) = trimmed.strip_prefix("#### ") {
            let st = Style::default()
                .fg(theme.yellow)
                .add_modifier(Modifier::BOLD);
            lines.push(rich_spans_to_line(render_inline_rich(rest, st, theme, 0)));
        } else if let Some(rest) = trimmed.strip_prefix("> ") {
            let alert_style = if rest.starts_with("[!WARNING]") || rest.starts_with("[!CAUTION]") {
                Style::default().fg(theme.yellow)
            } else if rest.starts_with("[!IMPORTANT]") {
                Style::default().fg(theme.magenta)
            } else if rest.starts_with("[!TIP]") {
                Style::default().fg(theme.green)
            } else if rest.starts_with("[!NOTE]") {
                Style::default().fg(theme.cyan)
            } else {
                Style::default().fg(theme.fg_soft)
            };
            let mut spans = vec![(Span::styled("│ ", Style::default().fg(theme.border)), None)];
            spans.extend(render_inline_rich(rest, alert_style, theme, 0));
            lines.push(rich_spans_to_line(spans));
        } else if let Some(rest) = trimmed
            .strip_prefix("- [x] ")
            .or_else(|| trimmed.strip_prefix("- [X] "))
        {
            let mut spans = vec![(Span::styled("✓ ", Style::default().fg(theme.green)), None)];
            spans.extend(render_inline_rich(rest, base, theme, 0));
            lines.push(rich_spans_to_line(spans));
        } else if let Some(rest) = trimmed.strip_prefix("- [ ] ") {
            let mut spans = vec![(Span::styled("○ ", Style::default().fg(theme.muted)), None)];
            spans.extend(render_inline_rich(rest, base, theme, 0));
            lines.push(rich_spans_to_line(spans));
        } else if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let indent = raw_line.len() - trimmed.len();
            let mut spans = vec![(
                Span::styled(
                    format!("{}• ", " ".repeat(indent)),
                    Style::default().fg(theme.orange),
                ),
                None,
            )];
            spans.extend(render_inline_rich(rest, base, theme, 0));
            lines.push(rich_spans_to_line(spans));
        } else {
            lines.push(rich_spans_to_line(render_inline_rich(
                raw_line, base, theme, 0,
            )));
        }
        idx += 1;
    }

    // Flush unclosed streaming code fence gracefully.
    if fence.is_some() && !fence_buf.is_empty() {
        lines.push(RichLine::plain(Line::from(Span::styled(
            format!(
                "┌─ {} (streaming) ",
                if fence_lang.is_empty() {
                    "code"
                } else {
                    &fence_lang
                }
            ),
            Style::default().fg(theme.muted),
        ))));
        // Not cached: this text is gone with the next word.
        if fence_lang.eq_ignore_ascii_case("diff") || fence_lang.eq_ignore_ascii_case("patch") {
            for dl in fence_buf.lines() {
                lines.push(RichLine::plain(render_diff_line_with_theme(dl, theme)));
            }
        } else {
            lines.extend(
                highlight_open_block(&fence_buf, &fence_lang, theme)
                    .into_iter()
                    .map(RichLine::plain),
            );
        }
    }

    if lines.is_empty() {
        lines.push(RichLine::plain(Line::from("")));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_has_the_colors_of_the_theme() {
        let code = "// why\nfn main() { let x = \"hey\"; }";
        let color_of = |theme: &UiTheme, word: &str| {
            let lines = highlight_code_lines_with_theme(code, "rust", theme);
            let mut spans = lines.iter().flat_map(|line| &line.spans);
            let found = spans.find(|span| span.content.contains(word));
            found.unwrap_or_else(|| panic!("no {word}")).style.fg
        };
        let mut theme = UiTheme::terminal_ansi();
        for _ in 0..2 {
            assert_eq!(color_of(&theme, "why"), Some(theme.muted));
            assert_eq!(color_of(&theme, "fn"), Some(theme.magenta));
            assert_eq!(color_of(&theme, "main"), Some(theme.blue));
            assert_eq!(color_of(&theme, "hey"), Some(theme.green));
            assert_eq!(color_of(&theme, "x"), Some(theme.fg));
            // The next time with other colors.
            theme.green = Color::Rgb(1, 2, 3);
            theme.magenta = Color::Rgb(4, 5, 6);
        }
    }

    #[test]
    fn code_blocks_end_where_they_should_and_lose_nothing() {
        let show = |md: &str| -> Vec<String> {
            render_markdown_with_width(md, Color::White, Some(80))
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect()
        };
        assert_eq!(
            show("run ```ls``` now\n```echo hi```\nafter **that**"),
            ["run ls now", "echo hi", "after that"]
        );
        assert_eq!(
            show("````md\n```sh\nls\n```\n````\nafter"),
            ["┌─ md ", "```sh", "ls", "```", "└─", "after"]
        );
        assert_eq!(
            show("```\na\n```js\nb"),
            ["┌─ code (streaming) ", "a", "```js", "b"]
        );
    }

    #[test]
    fn parses_syw_and_markdown_image_markers() {
        assert_eq!(
            parse_syw_marker("⟦syw:256:03⟧"),
            Some(SywMarker::Row {
                slot_id: 256,
                row: 3
            })
        );
        assert_eq!(
            parse_syw_marker("⟦syw:ctrl:256⟧"),
            Some(SywMarker::Ctrl { slot_id: 256 })
        );
        assert_eq!(
            parse_syw_marker("⟦media:42⟧"),
            Some(SywMarker::Slot { slot_id: 42 })
        );
        assert_eq!(
            parse_syw_marker("⟦media:42:01⟧"),
            Some(SywMarker::Row {
                slot_id: 42,
                row: 1
            })
        );
        assert_eq!(
            parse_syw_marker("⟦media:ctrl:42⟧"),
            Some(SywMarker::Ctrl { slot_id: 42 })
        );
        let theme = UiTheme::terminal_ansi();
        let mmd_lines = render_markdown_for_timeline(
            "```mermaid\nflowchart LR\n  A --> B\n```",
            Some(80),
            &theme,
        );
        let mmd_plain: String = mmd_lines[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(
            parse_mermaid_marker(&mmd_plain),
            Some("flowchart LR\n  A --> B".to_string())
        );
        assert_eq!(
            parse_markdown_image("![Preview](/tmp/a.png)"),
            Some(("Preview".into(), "/tmp/a.png".into()))
        );
        assert_eq!(
            parse_markdown_image("![Preview](</tmp/my image.png> \"Title\")"),
            Some(("Preview".into(), "/tmp/my image.png".into()))
        );
        let rendered = render_markdown("![Demo](/tmp/a.png)", Color::White);
        let plain: String = rendered[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(
            parse_markdown_image(&plain),
            Some(("Demo".into(), "/tmp/a.png".into()))
        );
    }

    #[test]
    fn renders_streaming_fence_and_diff() {
        let md = "# Title\n```rust\nfn main() {}\n```\n- item **bold**";
        let out = render_markdown(md, Color::White);
        assert!(out.len() >= 4);
        let color = |line| {
            let line = render_diff_line_with_theme(line, &UiTheme::terminal_ansi());
            line.spans[0].style.fg
        };
        assert_eq!(color("+added"), Some(Color::Green));
        assert_eq!(color("-removed"), Some(Color::Red));
    }

    #[test]
    fn sanitizes_tabs_cr_and_ansi_sequences() {
        assert_eq!(
            sanitize_terminal_text("a\tb\r\n\x1b[31mred\x1b[0m\x1b]0;title\x07\x08!"),
            "a    b\nred!"
        );
        assert_eq!(sanitize_terminal_text("\x1b]7;file:///x\x1b\\ok"), "ok");
    }

    #[test]
    fn renders_gfm_table_responsive_mobile_and_desktop() {
        let md = "| Planet | Color | Field note |\n\
                  |:--|:--|:--|\n\
                  | **Mint** | Pale cyan | Finishes three laps before Biscuit finishes one. |\n\
                  | **Blush** | Dusty pink | Best viewed with a cup of tea. |\n\
                  | **Biscuit** | Golden yellow | Named five minutes before dinner. |";

        for width in [50usize, 120usize] {
            let lines = render_markdown_with_width(md, Color::White, Some(width));
            let text: Vec<String> = lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            let joined = text.join("\n");
            assert!(joined.contains('┌') && joined.contains('├') && joined.contains('└'));
            assert!(joined.contains("Mint"));
            assert!(
                !joined.contains("**Mint**"),
                "raw bold markers leaked:\n{joined}"
            );
            assert!(
                !joined.contains(":--"),
                "raw delimiter row leaked:\n{joined}"
            );
            for line in &text {
                assert!(
                    line.width() <= width,
                    "table line exceeded width {width} (got {}): {line}",
                    line.width()
                );
            }
        }
    }

    #[test]
    fn table_handles_escaped_pipes_code_pipes_and_ultra_narrow_cards() {
        let md = "| Key | Val |\n| :--- | ---: |\n| a\\|b | `x|y` |";
        let lines = render_markdown_with_width(md, Color::White, Some(60));
        let joined: String = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("a|b"));
        assert!(joined.contains("x|y"));

        let wide_cols = "| A | B | C | D | E |\n|---|---|---|---|---|\n| 1 | 2 | 3 | 4 | 5 |";
        let card_lines = render_markdown_with_width(wide_cols, Color::White, Some(24));
        let card_text: String = card_lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(card_text.contains("▸ 1"));
        assert!(card_text.contains("B: 2"));

        // Header-only narrow table stays visible and strips inline markers from card labels.
        let hdr_only = "| **A** | `B` | C | D |\n|---|---|---|---|";
        let hdr_lines = render_markdown_with_width(hdr_only, Color::White, Some(16));
        let hdr_text: String = hdr_lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(hdr_text.contains("A") && hdr_text.contains("B") && !hdr_text.contains("**A**"));

        // Backslash parity, escaped pipe in code, and unclosed backtick.
        assert_eq!(split_table_cells("| a\\\\| b |"), vec!["a\\", "b"]);
        assert_eq!(split_table_cells("| `a\\|b` | c |"), vec!["`a|b`", "c"]);
        assert_eq!(
            split_table_cells("| `unclosed | ok |"),
            vec!["`unclosed", "ok"]
        );
    }

    #[test]
    fn renders_markdown_and_bare_links_with_exact_spans_and_wrapping() {
        let theme = UiTheme::terminal_ansi();
        let md = "See [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)) and **[`notes.md`](file:///tmp/notes.md#L12-L20)** or https://example.com/a(b). Not `https://code.invalid`.";
        let rich = render_markdown_for_timeline_rich(md, Some(120), &theme);
        assert_eq!(rich.len(), 1);
        let plain: String = rich[0]
            .line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(
            plain,
            "See Rust and notes.md or https://example.com/a(b). Not https://code.invalid."
        );
        assert_eq!(rich[0].links.len(), 3);
        let slice = |l: &LinkSpan| -> String {
            plain
                .chars()
                .skip(l.col_start as usize)
                .take((l.col_end - l.col_start) as usize)
                .collect()
        };
        assert_eq!(slice(&rich[0].links[0]), "Rust");
        assert_eq!(
            rich[0].links[0].target,
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
        assert_eq!(slice(&rich[0].links[1]), "notes.md");
        assert_eq!(rich[0].links[1].target, "file:///tmp/notes.md#L12-L20");
        assert_eq!(slice(&rich[0].links[2]), "https://example.com/a(b)");
        assert_eq!(rich[0].links[2].target, "https://example.com/a(b)");

        // Wrapping a long link keeps clickable ranges on every wrapped segment.
        let wrapped = wrap_rich_line(
            render_markdown_for_timeline_rich(
                "[super-long-clickable-label](https://example.org)",
                Some(80),
                &theme,
            )
            .pop()
            .unwrap(),
            12,
        );
        assert!(wrapped.len() >= 2);
        for wl in &wrapped {
            assert_eq!(wl.links.len(), 1);
            assert_eq!(wl.links[0].target, "https://example.org");
        }

        // Links inside GFM tables retain accurate column offsets.
        let tbl = "| File | Link |\n|---|---|\n| main | [open](file:///tmp/main.rs#L5) |";
        let tbl_lines = render_markdown_for_timeline_rich(tbl, Some(60), &theme);
        let link_line = tbl_lines
            .iter()
            .find(|r| !r.links.is_empty())
            .expect("table link line");
        let tplain: String = link_line
            .line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        let lk = &link_line.links[0];
        let label_cols: String = tplain
            .chars()
            .skip(lk.col_start as usize)
            .take((lk.col_end - lk.col_start) as usize)
            .collect();
        assert_eq!(label_cols, "open");
        assert_eq!(lk.target, "file:///tmp/main.rs#L5");
    }

    #[test]
    fn markdown_uses_warm_accents_for_h2_h4_bullets_and_high_contrast_links() {
        let raw = r##"
mode = "dark"
accent = "#7d82d9"
background = "#060B1E"
foreground = "#ffcead"
orange = "#eb8b54"
yellow = "#E9BB4F"
cyan = "#a3bfd1"
magenta = "#c89dc1"
"##;
        let theme =
            UiTheme::parse_omarchy_colors_toml(raw, "ethereal".into(), "g1".into()).unwrap();
        let md = "## Section\n#### Sub\n- [link](https://example.com)";
        let lines = render_markdown_for_timeline(md, Some(80), &theme);
        assert_eq!(lines[0].spans[0].style.fg, Some(theme.orange));
        assert_eq!(lines[1].spans[0].style.fg, Some(theme.yellow));
        assert_eq!(lines[2].spans[0].style.fg, Some(theme.orange));
        assert_eq!(lines[2].spans[1].style.fg, Some(theme.cyan));
    }

    fn colors(lines: &[Line<'_>]) -> Vec<Vec<(String, Option<Color>)>> {
        let span = |s: &Span<'_>| (s.content.to_string(), s.style.fg);
        lines
            .iter()
            .map(|l| l.spans.iter().map(span).collect())
            .collect()
    }

    #[test]
    fn a_line_comment_ends_with_its_line() {
        let t = UiTheme::terminal_ansi();
        for (lang, comment, code) in [
            ("python", "# c", "def f():"),
            ("bash", "# c", "echo 'a'"),
            ("js", "// c", "let x = 1;"),
            ("go", "// c", "func f() {}"),
            ("sql", "-- c", "select 1;"),
        ] {
            let after_comment = highlight_code(&format!("{comment}\n{code}\n"), lang, &t);
            let alone = highlight_code(code, lang, &t);
            assert_eq!(colors(&after_comment)[1..], colors(&alone)[..], "{lang}");
        }
    }

    #[test]
    fn a_block_that_grows_looks_as_if_it_had_come_at_once() {
        let t = UiTheme::terminal_ansi();
        let code = "/* a\n b */ fn f() {\n\n    \"日本\n x\" // c\n}\n\n\nlet y = 'a';\n";
        let ends = code.char_indices().map(|(at, _)| at).skip(1);
        for end in ends.chain([code.len(), 9, 29]) {
            // A part of a line comes with an end of its own, as in the code of an open fence.
            let part = format!("{}\n", &code[..end]);
            assert_eq!(
                colors(&highlight_open_block(&part, "rust", &t)),
                colors(&highlight_code(&part, "rust", &t)),
                "{part:?}"
            );
        }
        let other = highlight_open_block("fn f() {}\n", "python", &t);
        assert_eq!(
            colors(&other),
            colors(&highlight_code("fn f() {}\n", "python", &t))
        );
    }
}
