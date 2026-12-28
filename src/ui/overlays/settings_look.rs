//! The tabs Bar, Colors and Plugins of the settings: what is on them and how it is drawn.
//! Their keys are in `src/tui/settings_look.rs`.

use super::*;
use crate::state::bar::{BarEntry, FILL, NEWLINE};
use crate::state::plugins::PluginInfo;
use crate::state::watch::plugins_dir;
use crate::ui::bar::{bar_problems, entry_preview, BAR_ITEMS};
use crate::ui::theme::THEME_ROLES;

const MAX_LIST_ROWS: usize = 14;
const MAX_ABOUT_ROWS: usize = 5;
/// The list needs this much room to show the entries of the bar twice, as text and as they look.
const PREVIEW_MIN_COLS: usize = 56;
/// `Narrow separator` and a space.
const LABEL_COLS: usize = 17;
const KEY_PREFIX: &str = "key.";
const EDIT_SIGN: &str = " ✎ ";
const CHIP_GAP: &str = "  ";

/// Something on the tabs Bar and Colors that can be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookField {
    Entry(usize),
    /// An entry that will get this place in the bar.
    NewEntry(usize),
    Corner,
    Separator,
    NarrowSeparator,
    NarrowBelow,
    Theme,
    Color(&'static str),
}

impl LookField {
    /// Its name in `settings_editing_text`. Where it is a setting, it is the key of that.
    pub fn key(self) -> String {
        match self {
            Self::Entry(at) => format!("bar.{at}"),
            Self::NewEntry(at) => format!("bar+{at}"),
            Self::Corner => "composer_corner".into(),
            Self::Separator => "bar_separator".into(),
            Self::NarrowSeparator => "bar_separator_narrow".into(),
            Self::NarrowBelow => "bar_narrow_below".into(),
            Self::Theme => "theme".into(),
            Self::Color(role) => format!("color.{role}"),
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        let place = |prefix| key.strip_prefix(prefix)?.parse().ok();
        Some(match key {
            "composer_corner" => Self::Corner,
            "bar_separator" => Self::Separator,
            "bar_separator_narrow" => Self::NarrowSeparator,
            "bar_narrow_below" => Self::NarrowBelow,
            "theme" => Self::Theme,
            _ => match key.strip_prefix("color.") {
                Some(name) => Self::Color(THEME_ROLES.iter().find(|(role, _)| *role == name)?.0),
                None => place("bar.")
                    .map(Self::Entry)
                    .or_else(|| place("bar+").map(Self::NewEntry))?,
            },
        })
    }

    pub fn label(self) -> String {
        match self {
            Self::Entry(at) | Self::NewEntry(at) => format!("Bar entry {}", at + 1),
            Self::Corner => "Composer corner".into(),
            Self::Separator => "Separator".into(),
            Self::NarrowSeparator => "Narrow separator".into(),
            Self::NarrowBelow => "Narrow below".into(),
            Self::Theme => "Theme".into(),
            Self::Color(role) => format!("Color {role}"),
        }
    }

    /// Whether its text has `{items}` in it.
    pub fn has_items(self) -> bool {
        matches!(self, Self::Entry(_) | Self::NewEntry(_) | Self::Corner)
    }

    /// The value as the user edits it.
    pub fn text(self, app: &AppState) -> String {
        let settings = &app.settings;
        match self {
            Self::Entry(at) => settings.bar.get(at).map(BarEntry::to_line),
            Self::NewEntry(_) => None,
            Self::Corner => Some(settings.composer_corner.to_line()),
            Self::Separator => Some(settings.bar_separator.clone()),
            Self::NarrowSeparator => Some(settings.bar_separator_narrow.clone()),
            Self::NarrowBelow => Some(settings.bar_narrow_below.to_string()),
            Self::Theme => Some(settings.theme.clone()),
            Self::Color(role) => {
                let own = settings.colors.get(role).cloned();
                own.or_else(|| Some(color_text(app.theme.role(role)?, &app.theme)))
            }
        }
        .unwrap_or_default()
    }

    fn about(self) -> &'static str {
        match self {
            Self::Entry(_) | Self::NewEntry(_) => {
                "Text with {items}. As JSON it can also have run, every, color, click, separator and min_width."
            }
            Self::Corner => {
                "The lower right corner of the composer, written like an entry of the bar. (composer_corner)"
            }
            Self::Separator => "Goes between two entries of the bar. (bar_separator)",
            Self::NarrowSeparator => {
                "The separator on a narrow terminal. (bar_separator_narrow)"
            }
            Self::NarrowBelow => {
                "Columns below which the bar takes its short form, 0-400. (bar_narrow_below)"
            }
            Self::Theme => {
                "auto: Omarchy's theme, else the terminal. terminal: the terminal's colors. Others are files in the folder themes, next to settings.json. (theme)"
            }
            Self::Color(role) => THEME_ROLES
                .iter()
                .find(|(name, _)| *name == role)
                .map_or("", |(_, about)| about),
        }
    }
}

/// A color as the user would write it.
fn color_text(color: Color, t: &Theme) -> String {
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Reset => "default".into(),
        Color::Indexed(n) => n.to_string(),
        named => (0..16u8)
            .map(|n| n.to_string())
            .find(|n| t.color(n) == Some(named))
            .unwrap_or_default(),
    }
}

/// What the tab Bar or Colors lists.
pub fn look_fields(app: &AppState) -> Vec<LookField> {
    match app.settings_tab {
        SettingsTab::Bar => (0..app.settings.bar.len())
            .map(LookField::Entry)
            .chain([
                LookField::Corner,
                LookField::Separator,
                LookField::NarrowSeparator,
                LookField::NarrowBelow,
            ])
            .collect(),
        SettingsTab::Colors => {
            let query = app.overlay_query.trim().to_lowercase();
            let roles = THEME_ROLES.iter().map(|(role, _)| LookField::Color(role));
            std::iter::once(LookField::Theme)
                .chain(roles)
                .filter(|field| {
                    let text = format!("{} {}", field.label(), field.about());
                    text.to_lowercase().contains(&query)
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// What is being edited on these tabs.
pub fn edited_field(app: &AppState) -> Option<LookField> {
    let (key, _) = app.settings_editing_text.as_ref()?;
    LookField::from_key(key)
}

/// Splits the text that is being edited at its cursor.
pub fn draft_at_cursor(app: &AppState) -> (&str, &str) {
    let draft = app
        .settings_editing_text
        .as_ref()
        .map_or("", |(_, draft)| draft.as_str());
    let after = app.settings_edit.after_cursor;
    let at = match after.checked_sub(1) {
        Some(back) => draft.char_indices().rev().nth(back).map_or(0, |(at, _)| at),
        None => draft.len(),
    };
    draft.split_at(at)
}

/// How many rows can be selected.
pub fn look_row_count(app: &AppState) -> usize {
    if edited_field(app).is_some_and(LookField::has_items) {
        return bar_suggestions(app).len();
    }
    match app.settings_tab {
        SettingsTab::Plugins => app.plugins.list.len(),
        _ => look_fields(app).len(),
    }
}

/// Something that can stand between braces in the bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarSuggestion {
    pub name: String,
    pub about: String,
    /// More has to be typed after it.
    pub is_start: bool,
}

/// The name that is being typed after a `{` that is still open.
pub fn typed_item(before_cursor: &str) -> Option<&str> {
    let at = before_cursor.rfind('{')?;
    let name = &before_cursor[at + 1..];
    let braces = before_cursor[..=at].chars().rev();
    // `{{` is a brace, and `{"` is where JSON starts.
    let is_open = braces.take_while(|c| *c == '{').count() % 2 == 1;
    (is_open && !name.contains(['}', '"'])).then_some(name)
}

/// The items that fit what is typed at the cursor, best first.
pub fn bar_suggestions(app: &AppState) -> Vec<BarSuggestion> {
    let typed = typed_item(draft_at_cursor(app).0).unwrap_or_default();
    let typed = typed.trim().to_lowercase();
    let item = |name: &str, about: &str| BarSuggestion {
        name: name.into(),
        about: one_line(about),
        is_start: false,
    };
    let mut all: Vec<BarSuggestion> = if typed.starts_with(KEY_PREFIX) {
        let actions = BUILTIN_SHORTCUTS.iter().map(|spec| (spec.id, spec.label));
        let own = &app.plugins.commands;
        let commands = own
            .iter()
            .map(|c| (c.name.as_str(), c.description.as_str()));
        actions
            .chain(BINDABLE_SLASH_COMMANDS.iter().copied())
            .chain(commands)
            .map(|(target, about)| item(&format!("{KEY_PREFIX}{target}"), about))
            .collect()
    } else {
        let bare = |sign: &'static str| sign.trim_matches(['{', '}']);
        let of_plugins = app.plugins.items.keys().map(|name| {
            let plugin = name.split('.').next().unwrap_or(name);
            item(name, &format!("From the plugin {plugin}"))
        });
        let mut all: Vec<_> = BAR_ITEMS
            .iter()
            .map(|(name, about)| item(name, about))
            .chain(of_plugins)
            .collect();
        all.push(item(bare(FILL), "Alone: pushes the rest to the right"));
        all.push(item(bare(NEWLINE), "Alone: starts a new row"));
        all.push(BarSuggestion {
            is_start: true,
            ..item(KEY_PREFIX, "Keys of a shortcut or /command")
        });
        all
    };
    all.retain(|s| s.name.to_lowercase().contains(&typed));
    all.sort_by_key(|s| {
        let name = s.name.to_lowercase();
        (name != typed, !name.starts_with(&typed))
    });
    all
}

type Chip = (&'static str, KeyCode, KeyModifiers);

/// The keys that do something now. Each is a button as well.
fn footer_chips(app: &AppState, selected: Option<LookField>) -> Vec<Chip> {
    let key = |label, code| (label, code, KeyModifiers::NONE);
    let letter = |label, c| key(label, KeyCode::Char(c));
    if let Some(field) = edited_field(app) {
        let mut chips = vec![key("Enter save", KeyCode::Enter)];
        if field.has_items() {
            chips.push(key("Tab insert", KeyCode::Tab));
        }
        chips.push(("Ctrl+U clear", KeyCode::Char('u'), KeyModifiers::CONTROL));
        chips.push(key("Esc cancel", KeyCode::Esc));
        return chips;
    }
    let edit = key("Enter edit", KeyCode::Enter);
    let mut chips = match (app.settings_tab, selected) {
        (SettingsTab::Bar, Some(LookField::Entry(_))) => vec![
            edit,
            letter("n add", 'n'),
            letter("d remove", 'd'),
            letter("K up", 'K'),
            letter("J down", 'J'),
            letter("m corner", 'm'),
        ],
        (SettingsTab::Bar, Some(LookField::Corner)) => {
            vec![edit, letter("n add", 'n'), letter("m to bar", 'm')]
        }
        (SettingsTab::Bar, _) => vec![edit, letter("n add", 'n'), letter("d default", 'd')],
        (SettingsTab::Colors, Some(LookField::Theme)) => {
            vec![key("← back", KeyCode::Left), key("→ next", KeyCode::Right)]
        }
        (SettingsTab::Colors, Some(_)) => vec![edit, key("Del theme's", KeyCode::Delete)],
        (SettingsTab::Plugins, _) => vec![key("Enter on/off", KeyCode::Enter)],
        _ => Vec::new(),
    };
    if app.settings_tab == SettingsTab::Bar {
        chips.push(match app.settings_edit.reset_asked {
            true => letter("r really reset", 'r'),
            false => letter("r reset", 'r'),
        });
    }
    chips.push(key("Esc", KeyCode::Esc));
    chips
}

/// Breaks the buttons into rows of `width` columns.
fn chip_rows(chips: Vec<Chip>, width: usize) -> Vec<Vec<Chip>> {
    let mut rows: Vec<Vec<Chip>> = vec![Vec::new()];
    let mut used = 1;
    for chip in chips {
        let cols = chip.0.width();
        if used + cols > width && used > 1 {
            rows.push(Vec::new());
            used = 1;
        }
        used += cols + CHIP_GAP.width();
        rows.last_mut().expect("there is a row").push(chip);
    }
    rows
}

/// Cuts spans to `width` columns.
fn cut(spans: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    let mut lines = wrap_styled_spans(spans, width.max(1)).into_iter();
    lines.next().unwrap_or_default()
}

/// What a bar entry shows, or in words why it shows nothing.
fn preview(app: &AppState, entry: &BarEntry, screen: u16, room: usize) -> Vec<Span<'static>> {
    let note = |text: &str| {
        let style = Style::default().fg(app.theme.muted);
        let text = truncate_display(text, room);
        vec![Span::styled(text, style.add_modifier(Modifier::ITALIC))]
    };
    match entry.text.trim() {
        FILL => note("the rest goes right"),
        NEWLINE => note("a new row"),
        _ => match entry_preview(app, entry, screen, room) {
            Some(line) => line.spans,
            None => note("nothing now"),
        },
    }
}

/// The text that is being edited, with its cursor in sight.
fn draft_spans(app: &AppState, width: usize) -> Vec<Span<'static>> {
    let t = &app.theme;
    let (before, after) = draft_at_cursor(app);
    let room = width.saturating_sub(EDIT_SIGN.width() + 1).max(4);
    let kept_after = after.width().min(room / 3);
    let before_room = room - kept_after;
    let before = match before.width() > before_room {
        true => format!("…{}", end_that_fits(before, before_room - 1)),
        false => before.to_string(),
    };
    let after = truncate_display(after, room - before.width());
    let bright = Style::default().fg(t.fg_bright);
    let sign = Style::default().fg(t.yellow).add_modifier(Modifier::BOLD);
    vec![
        Span::styled(EDIT_SIGN, sign),
        Span::styled(before, bright),
        Span::styled("▏", Style::default().fg(t.yellow)),
        Span::styled(after, bright),
    ]
}

/// The problem of an entry that is already in the settings.
fn known_problem(problems: &[String], field: LookField) -> Option<&str> {
    let place = match field {
        LookField::Entry(at) => format!("bar[{at}]: "),
        LookField::Corner => "composer_corner: ".into(),
        _ => return None,
    };
    problems.iter().find_map(|p| p.strip_prefix(&place))
}

struct Look<'a> {
    app: &'a AppState,
    screen: u16,
    problems: Vec<String>,
}

impl Look<'_> {
    fn fg(&self, color: Color) -> Style {
        Style::default().fg(color)
    }

    fn field_row(&self, field: LookField, width: usize) -> Vec<Span<'static>> {
        let app = self.app;
        let t = &app.theme;
        let is_edited = edited_field(app) == Some(field);
        let value = match is_edited {
            true => draft_at_cursor(app).0.to_string() + draft_at_cursor(app).1,
            false => field.text(app),
        };
        let shown = sanitize_terminal_text(&value);
        let label = |text: &str, color| {
            let text = truncate_display(text, LABEL_COLS - 1);
            Span::styled(format!("{text:<LABEL_COLS$}"), self.fg(color))
        };
        let room = width.saturating_sub(LABEL_COLS);
        match field {
            LookField::Entry(at) => {
                let color = match known_problem(&self.problems, field) {
                    Some(_) => t.red,
                    None => t.fg,
                };
                let entry = &app.settings.bar[at];
                if width < PREVIEW_MIN_COLS {
                    return vec![Span::styled(
                        truncate_display(&shown, width),
                        self.fg(color),
                    )];
                }
                let entries = app.settings.bar.iter();
                let widest = entries.map(|e| e.to_line().width()).max().unwrap_or(0);
                let text_w = widest.min(width * 3 / 5);
                let text = truncate_display(&shown, text_w);
                let gap = " ".repeat(text_w - text.width() + 2);
                let mut spans = vec![Span::styled(format!("{text}{gap}"), self.fg(color))];
                spans.extend(preview(app, entry, self.screen, width - text_w - 2));
                spans
            }
            LookField::Corner => {
                let color = match known_problem(&self.problems, field) {
                    Some(_) => t.red,
                    None => t.fg,
                };
                let mut spans = vec![label("Composer corner", t.cyan)];
                if shown.is_empty() {
                    spans.push(Span::styled("empty", self.fg(t.muted)));
                    return spans;
                }
                let text = truncate_display(&shown, room);
                let left = room.saturating_sub(text.width() + 2);
                spans.push(Span::styled(format!("{text}  "), self.fg(color)));
                if width >= PREVIEW_MIN_COLS && left > 0 {
                    let corner = &app.settings.composer_corner;
                    spans.extend(preview(app, corner, self.screen, left));
                }
                spans
            }
            LookField::Separator | LookField::NarrowSeparator => vec![
                label(&field.label(), t.cyan),
                Span::styled(
                    truncate_display(&format!("\"{shown}\""), room),
                    self.fg(t.fg),
                ),
            ],
            LookField::NarrowBelow => vec![
                label(&field.label(), t.cyan),
                Span::styled(
                    match app.settings.bar_narrow_below {
                        _ if is_edited => shown,
                        0 => "‹ Off ›".into(),
                        n => format!("‹ {n} ›"),
                    },
                    self.fg(t.fg),
                ),
            ],
            LookField::Theme => vec![
                label("theme", t.cyan),
                Span::styled(
                    format!("‹ {} ›", truncate_display(&shown, room.saturating_sub(4))),
                    self.fg(t.fg_bright).add_modifier(Modifier::BOLD),
                ),
            ],
            LookField::Color(role) => self.color_row(role, &shown, is_edited, width),
            LookField::NewEntry(_) => Vec::new(),
        }
    }

    fn color_row(
        &self,
        role: &'static str,
        value: &str,
        is_edited: bool,
        width: usize,
    ) -> Vec<Span<'static>> {
        const ROLE_COLS: usize = 13;
        const VALUE_COLS: usize = 10;
        let t = &self.app.theme;
        let is_own = self.app.settings.colors.contains_key(role);
        let color = match is_edited {
            true => t.color(value),
            false => t.role(role),
        };
        let swatch = match color {
            Some(Color::Reset) => Span::styled("░░░ ", self.fg(t.muted)),
            Some(color) => Span::styled("███ ", self.fg(color)),
            None => Span::styled(" ?  ", self.fg(t.red)),
        };
        let is_wrong = is_own && !is_edited && t.color(value).is_none();
        let value_color = match (is_wrong, is_own || is_edited) {
            (true, _) => t.red,
            (_, true) => t.yellow,
            _ => t.muted,
        };
        // The star marks what the user has changed, as in the list of shortcuts.
        let star = if is_own { "*" } else { "" };
        let value = truncate_display(&format!("{value}{star}"), VALUE_COLS);
        let about = LookField::Color(role).about();
        let room = width.saturating_sub(4 + ROLE_COLS + VALUE_COLS + 1);
        vec![
            swatch,
            Span::styled(format!("{role:<ROLE_COLS$}"), self.fg(t.fg)),
            Span::styled(format!("{value:<VALUE_COLS$} "), self.fg(value_color)),
            Span::styled(truncate_display(about, room), self.fg(t.muted)),
        ]
    }

    fn plugin_row(&self, plugin: &PluginInfo) -> Vec<Span<'static>> {
        let app = self.app;
        let t = &app.theme;
        let is_on = app.settings.plugin_enabled(&plugin.name);
        let (sign, color) = match (&plugin.error, is_on) {
            (Some(_), true) => ("✗  ", t.red),
            (_, true) => (checkbox(true), t.green),
            (_, false) => (checkbox(false), t.muted),
        };
        let place = match &plugin.path {
            None => "built in".to_string(),
            Some(path) => home_as_tilde(&path.display().to_string()),
        };
        let mut spans = vec![
            Span::styled(sign, self.fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(format!("{:<12} ", plugin.name), self.fg(t.fg)),
            Span::styled(if is_on { "on   " } else { "off  " }, self.fg(color)),
        ];
        let commands = app.plugins.commands.iter();
        for command in commands.filter(|c| c.plugin == plugin.name) {
            let keys = &app.settings.shortcuts;
            let keys = resolve_shortcut_for_target(&command.name, keys, &app.plugins.commands);
            let name = sanitize_terminal_text(&command.name);
            spans.push(Span::styled(format!("{name} "), self.fg(t.cyan)));
            if let Some(keys) = keys {
                spans.push(Span::styled(format!("{keys} "), self.fg(t.orange)));
            }
        }
        spans.push(Span::styled(
            format!(" {}", sanitize_terminal_text(&place)),
            self.fg(t.muted),
        ));
        spans
    }

    /// What stands below the list.
    fn about(&self, selected: Option<LookField>, width: usize) -> Vec<Vec<Span<'static>>> {
        let app = self.app;
        let t = &app.theme;
        let mut lines = Vec::new();
        let mut say = |text: &str, color| {
            let text = one_line(text);
            let spans = vec![Span::styled(text, self.fg(color))];
            lines.extend(wrap_styled_spans(spans, width));
        };
        if let Some(problem) = &app.settings_edit.problem {
            say(problem, t.red);
        }
        if app.settings_edit.reset_asked {
            say("Press r again to reset all of this tab.", t.yellow);
        }
        if let Some(field) = edited_field(app).filter(|field| field.has_items()) {
            let (before, after) = draft_at_cursor(app);
            let entry = BarEntry::from_line(&format!("{before}{after}"));
            say(field.about(), t.fg_soft);
            if let Ok(entry) = entry {
                let mut now = vec![Span::styled("Now: ", self.fg(t.muted))];
                now.extend(preview(app, &entry, self.screen, width.saturating_sub(5)));
                lines.push(now);
            }
            return lines;
        }
        if app.settings_tab == SettingsTab::Plugins {
            if app.plugins.list.iter().all(|plugin| plugin.path.is_none()) {
                let dir = home_as_tilde(&plugins_dir().display().to_string());
                say(
                    &format!("Yours go in {dir}. Ask the agent for one."),
                    t.fg_soft,
                );
            }
            let Some(plugin) = app.plugins.list.get(app.overlay_selected) else {
                return lines;
            };
            if let Some(error) = &plugin.error {
                say(error, t.red);
            }
            if let Some(path) = &plugin.path {
                say(&home_as_tilde(&path.display().to_string()), t.muted);
            }
            let commands = app.plugins.commands.iter();
            for command in commands.filter(|c| c.plugin == plugin.name) {
                say(
                    &format!("{} {}", command.name, command.description),
                    t.muted,
                );
            }
            return lines;
        }
        if let Some(field) = selected {
            if let Some(problem) = known_problem(&self.problems, field) {
                say(problem, t.red);
            }
            say(field.about(), t.fg_soft);
        }
        lines
    }
}

pub(super) fn home_as_tilde(path: &str) -> String {
    let home = dirs::home_dir().unwrap_or_default();
    match std::path::Path::new(path).strip_prefix(&home) {
        Ok(rest) if home.parent().is_some() => format!("~/{}", rest.display()),
        _ => path.into(),
    }
}

pub(super) fn render_look(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let look = Look {
        app,
        screen: full.width,
        problems: bar_problems(app),
    };
    let tab = app.settings_tab;
    let edited = edited_field(app);
    let is_picking = edited.is_some_and(LookField::has_items);
    let fields = look_fields(app);
    let count = look_row_count(app);
    let selected = app.overlay_selected.min(count.saturating_sub(1));
    let current = edited.or_else(|| fields.get(selected).copied());

    // As wide as the other tabs, so that the strip stays where it is.
    let w = compact_modal_width(full, 64, 46, 68);
    let inner_w = usize::from(w.saturating_sub(2));
    let about = look.about(current, inner_w.saturating_sub(2).max(1));
    let about_rows = about.len().min(MAX_ABOUT_ROWS);
    let foot_rows = chip_rows(footer_chips(app, current), inner_w);
    let list_rows = count.clamp(1, MAX_LIST_ROWS);
    let max_h = ((u32::from(full.height) * 78 / 100) as u16).max(10);
    let rows = 2 + 1 + list_rows + 1 + about_rows + 1 + foot_rows.len();
    let h = compact_modal_height(full, rows, 8, max_h);
    let shell = render_modal_shell(
        frame,
        centered_fixed_rect(full, w, h),
        ModalShellSpec {
            title: "Settings",
            badge: Some(("/settings", t.muted)),
            border_color: if edited.is_some() { t.yellow } else { t.accent },
            header_rows: 2,
            footer_rows: foot_rows.len() as u16,
            dividers: true,
        },
        t,
    );

    let mut hits = Vec::new();
    if let Some(header) = shell.header {
        let strip = Rect {
            height: 1,
            ..header
        };
        let (tabs, _) = settings_tabs(strip, tab, &mut hits, t);
        frame.render_widget(Paragraph::new(Line::from(tabs)), strip);
        let below = Rect::new(header.x, header.y + 1, header.width, 1).intersection(header);
        let note = |text: String| {
            let text = truncate_display(&text, usize::from(below.width));
            Paragraph::new(Span::styled(text, Style::default().fg(t.muted)))
        };
        if edited.is_some() {
            let draft = draft_spans(app, usize::from(below.width));
            frame.render_widget(Paragraph::new(Line::from(draft)), below);
        } else if tab == SettingsTab::Colors {
            render_modal_search(frame, below, &app.overlay_query, "Filter colors…", t);
        } else if tab == SettingsTab::Bar {
            frame.render_widget(
                note(" From left to right. Shift+↑↓ moves an entry.".into()),
                below,
            );
        } else {
            let on = app.plugins.list.iter();
            let on = on.filter(|p| app.settings.plugin_enabled(&p.name)).count();
            frame.render_widget(note(format!(" {on} of {count} on")), below);
        }
    }

    // The list keeps two rows whatever there is to say.
    let about_h = (about_rows as u16).min(shell.body.height.saturating_sub(3));
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(u16::from(about_h > 0)),
            Constraint::Length(about_h),
        ])
        .split(shell.body);
    let list = parts[0];
    let (start, end) = window_slice(count, selected, usize::from(list.height));
    push_list_row_hits(&mut hits, list, start, end);
    if count == 0 {
        let style_follows =
            is_picking && typed_item(draft_at_cursor(app).0).is_some_and(|name| name.contains(':'));
        let nothing = match tab {
            _ if style_follows => "A color, bold, italic, underline, dim",
            SettingsTab::Bar => "No such item.",
            SettingsTab::Colors => "No matching colors.",
            _ => "No plugins.",
        };
        render_modal_empty(frame, list, nothing, t);
    }
    let suggestions = match is_picking {
        true => bar_suggestions(app),
        false => Vec::new(),
    };
    let row_w = usize::from(list.width).saturating_sub(3);
    for (y, at) in (list.y..).zip(start..end) {
        let field = fields.get(at).copied().filter(|_| !is_picking);
        let is_edited = field.is_some() && field == edited;
        let rail = if edited.is_some() { t.yellow } else { t.accent };
        let is_selected = match edited {
            Some(_) if !is_picking => is_edited,
            _ => at == selected,
        };
        let chrome = modal_row_chrome(is_selected, false, rail, t);
        let spans = match (suggestions.get(at), field) {
            (Some(found), _) => {
                let close = if found.is_start { "…}" } else { "}" };
                let name = format!("{:<18} ", format!("{{{}{close}", found.name));
                let about = truncate_display(&found.about, row_w.saturating_sub(name.width()));
                vec![
                    Span::styled(name, Style::default().fg(t.cyan)),
                    Span::styled(about, Style::default().fg(t.muted)),
                ]
            }
            (_, Some(field)) => look.field_row(field, row_w),
            _ => look.plugin_row(&app.plugins.list[at]),
        };
        let mut row = vec![chrome.rail];
        row.extend(cut(spans, row_w).into_iter().map(|mut span| {
            if span.style.bg.is_none() {
                span.style.bg = Some(chrome.bg);
            }
            if is_selected {
                span.style = span.style.add_modifier(Modifier::BOLD);
            }
            span
        }));
        let row = if app.settings_tab == SettingsTab::Colors {
            highlight_modal_spans(row, 1, &app.overlay_query, t)
        } else {
            row
        };
        let place = Rect::new(list.x, y, list.width, 1);
        render_padded_row(frame, place, row, chrome.bg);
    }

    if about_h > 0 {
        render_modal_divider(frame, parts[1], t);
        let lines = about.into_iter().map(Line::from).collect::<Vec<_>>();
        let place = Rect {
            x: parts[2].x + 1,
            width: parts[2].width.saturating_sub(2),
            ..parts[2]
        };
        frame.render_widget(Paragraph::new(lines), place);
    }
    if let Some(footer) = shell.footer {
        let scroll = ModalScrollPos::from_window(selected, count, start, end);
        let last = foot_rows.len() - 1;
        for (at, chips) in foot_rows.into_iter().enumerate() {
            let y = footer.y + at as u16;
            let row = Rect::new(footer.x, y, footer.width, 1).intersection(footer);
            let mut spans = vec![Span::raw(" ")];
            let mut x = row.x + 1;
            for (label, code, modifiers) in chips {
                let cols = label.width() as u16;
                let hit = UiHit::OverlayKey(code, modifiers);
                push_clamped_hit(&mut hits, row, Rect::new(x, y, cols, 1), hit);
                x += cols + CHIP_GAP.width() as u16;
                let style = Style::default().fg(t.muted);
                spans.push(Span::styled(
                    label,
                    style.add_modifier(Modifier::UNDERLINED),
                ));
                spans.push(Span::raw(CHIP_GAP));
            }
            let scroll = scroll.filter(|_| at == last);
            render_modal_footer_spans(frame, row, spans, scroll, t);
        }
    }
    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
