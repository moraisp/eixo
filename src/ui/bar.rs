//! The bottom bar: what each item shows, and how the entries of the settings become rows.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::state::app::{ActivityState, AppState, BackgroundCompactionState};
use crate::state::bar::{has_open_brace, parse_text, BarEntry, Part, FILL, NEWLINE};
use crate::state::plugins::ItemClick;
use crate::team::WorkerState;
use crate::ui::keybindings::{
    action_from_target_id, lookup_builtin_shortcut, resolve_shortcut_for_target,
};
use crate::ui::kitty_media::{harness_icon_png, inline_icon_cols};
use crate::ui::layout::harness_icon;
use crate::ui::modal::{harness_accent_color, harness_short_label, short_cwd_label};
use crate::ui::overlays::{format_tok_short, format_usd, mode_color, speed_badge, UiHit};
use crate::ui::text::{one_line, truncate_display};
use crate::ui::theme::Theme;

/// What `{name}` in the bar can be, besides `{key.…}` and the items of plugins.
pub const BAR_ITEMS: &[(&str, &str)] = &[
    ("team", "TEAM, while team mode is on"),
    ("harness", "Icon of the harness"),
    ("harness.name", "Name of the harness"),
    ("model", "Name of the model"),
    ("model.id", "The model as its harness calls it"),
    ("effort", "Reasoning effort"),
    ("speed", "Fast mode, for models that have one"),
    ("executors", "Harness and state of the team's executors"),
    ("mode", "Permission mode"),
    ("folder", "Name of the folder"),
    ("path", "Whole path of the folder"),
    ("worktree", "Name of the git worktree"),
    ("branch", "Git branch"),
    ("context", "Gauge, percentage and tokens of the context"),
    ("context.bar", "Only the gauge"),
    ("context.percent", "Only the percentage"),
    ("context.tokens", "Only the tokens"),
    ("context.state", "Spinner or check mark of a compaction"),
    ("title", "Title of the session"),
    ("turns", "Number of turns"),
    ("cost", "What the session would cost through the API"),
    (
        "cache",
        "Share of the input that came from the prompt cache",
    ),
    ("tokens.in", "Input tokens of the session"),
    ("tokens.out", "Output tokens of the session"),
    ("tasks", "Number of commands in the background"),
    ("queue", "Number of prompts that wait"),
    ("output", "What the entry's `run` printed"),
];

/// Columns that a title may take.
const MAX_TITLE_COLS: usize = 40;
/// Items that can be long, in the order of `BAR_ITEMS`. They are cut if their entry does not fit.
const LONG_ITEMS: &[&str] = &[
    "model", "model.id", "folder", "path", "worktree", "branch", "title", "output",
];
const MIN_NAME_COLS: usize = 4;
/// What the frame of the composer and the space around the corner take.
const CORNER_FRAME_COLS: u16 = 6;

/// Offset in the chip, columns, and the PNG with its key.
type ChipIcon = (usize, u16, &'static str, &'static [u8]);

/// Text that has been laid out. Offsets count from its left end.
#[derive(Default)]
struct Chip {
    spans: Vec<Span<'static>>,
    width: usize,
    hits: Vec<(usize, usize, UiHit)>,
    icons: Vec<ChipIcon>,
}

impl Chip {
    fn new(text: &str, style: Style) -> Self {
        let mut chip = Self::default();
        chip.push(text, style);
        chip
    }

    fn push(&mut self, text: &str, style: Style) {
        let text = one_line(text);
        self.width += text.width();
        if !text.is_empty() {
            self.spans.push(Span::styled(text, style));
        }
    }

    fn append(&mut self, other: Self) {
        let by = self.width;
        self.width += other.width;
        self.spans.extend(other.spans);
        let hits = other.hits.into_iter().map(|(x, w, hit)| (x + by, w, hit));
        self.hits.extend(hits);
        let icons = other.icons.into_iter();
        self.icons
            .extend(icons.map(|(x, w, key, png)| (x + by, w, key, png)));
    }

    /// Makes all of it do one thing when it is clicked.
    fn on_click(mut self, hit: UiHit) -> Self {
        self.hits = vec![(0, self.width, hit)];
        self
    }

    fn patch(&mut self, style: Style) {
        for span in &mut self.spans {
            span.style = span.style.patch(style);
        }
    }

    /// Cuts it to `width` columns, with a sign that something is missing.
    fn cut(&mut self, width: usize) {
        if self.width <= width {
            return;
        }
        let mut room = width;
        self.spans.retain_mut(|span| {
            let own = span.content.width();
            if own < room {
                room -= own;
                return true;
            }
            let shown = std::mem::take(&mut room);
            // Longer than there is room for in any case.
            span.content = truncate_display(&format!("{} ", span.content), shown).into();
            shown > 0
        });
        self.width = self.spans.iter().map(|span| span.content.width()).sum();
        self.icons.retain(|(x, w, ..)| x + usize::from(*w) <= width);
        self.hits.retain_mut(|(x, w, _)| {
            *w = (*w).min(width.saturating_sub(*x));
            *w > 0
        });
    }

    /// Takes a space off its end, and says whether there was one.
    fn drop_space(&mut self) -> bool {
        let Some(last) = self.spans.last_mut() else {
            return false;
        };
        let Some(rest) = last.content.strip_suffix(' ') else {
            return false;
        };
        last.content = rest.to_string().into();
        self.width -= 1;
        true
    }
}

/// `GPT-6 (low)` without the effort, which has an item of its own.
fn strip_effort_suffix(label: &str, effort: Option<&str>) -> String {
    let Some(effort) = effort.filter(|e| !e.is_empty()) else {
        return label.into();
    };
    let lower = label.to_ascii_lowercase();
    let effort = effort.to_ascii_lowercase();
    let cut = [format!(" ({effort})"), format!(" {effort}")]
        .iter()
        .find_map(|suffix| lower.strip_suffix(suffix.as_str()))
        .map(str::len);
    label[..cut.unwrap_or(label.len())].into()
}

/// The effort of the model, if it has one.
pub fn shown_effort(app: &AppState) -> Option<String> {
    let slug = app.effective_model_slug();
    let own = app.effort.clone().filter(|e| !e.is_empty());
    if slug.is_empty() {
        return own;
    }
    let saved_effort = if crate::state::app::is_placeholder_model(&app.model) {
        app.settings
            .default_model_for(&app.driver, app.acp_agent_id.as_deref())
            .filter(|d| d.model.eq_ignore_ascii_case(&slug))
            .and_then(|d| d.effort.clone())
    } else {
        None
    };
    if app.effort_levels_for_model(Some(&slug)).is_empty() {
        return None;
    }
    own.or(saved_effort)
        .or_else(|| app.default_effort_for_model(Some(&slug)))
}

/// The icon of a harness, as a PNG or as a character.
fn icon_chip(osc_app: &str, t: &Theme, kitty_enabled: bool) -> Chip {
    let png = harness_icon_png(osc_app, t.is_light).filter(|_| kitty_enabled);
    if let Some((key, png)) = png {
        let cols = inline_icon_cols();
        return Chip {
            spans: vec![Span::raw(" ".repeat(cols as usize))],
            width: cols as usize,
            icons: vec![(0, cols, key, png)],
            ..Default::default()
        };
    }
    let color = harness_accent_color(osc_app, t);
    let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
    Chip::new(harness_icon(osc_app), style)
}

/// What the items are drawn from.
struct Items<'a> {
    app: &'a AppState,
    /// Room for words, not only for signs.
    wide: bool,
    kitty_enabled: bool,
}

impl Items<'_> {
    /// What `{name}` shows, which is nothing if there is no such item.
    fn draw(&self, name: &str, entry: &BarEntry) -> Chip {
        let app = self.app;
        let t = &app.theme;
        let fg = |color| Style::default().fg(color);
        let bold = |color| fg(color).add_modifier(Modifier::BOLD);
        let link = |color| fg(color).add_modifier(Modifier::UNDERLINED);
        let details = &app.token_details;
        let count = |n: u64| match n {
            0 => Chip::default(),
            _ => Chip::new(&n.to_string(), fg(t.fg_soft)),
        };
        let tokens = |n: u64| match n {
            0 => Chip::default(),
            _ => Chip::new(&format_tok_short(n), fg(t.fg_soft)),
        };
        match name {
            "team" if app.team.on => Chip::new("TEAM", bold(t.cyan)).on_click(UiHit::OpenTeam),
            "harness" => {
                icon_chip(&app.osc_app, t, self.kitty_enabled).on_click(UiHit::OpenHarness)
            }
            "harness.name" => {
                let color = harness_accent_color(&app.osc_app, t);
                let label = harness_short_label(&app.driver);
                Chip::new(label, link(color)).on_click(UiHit::OpenHarness)
            }
            "model" => {
                let style = bold(t.orange).add_modifier(Modifier::UNDERLINED);
                let name = self.model_name();
                let label = if name.is_empty() {
                    "…"
                } else {
                    name.as_str()
                };
                Chip::new(label, style).on_click(UiHit::OpenModel)
            }
            "model.id" => {
                let slug = app.effective_model_slug();
                if slug.is_empty() {
                    Chip::default()
                } else {
                    Chip::new(&slug, link(t.orange)).on_click(UiHit::OpenModel)
                }
            }
            "effort" => match shown_effort(app) {
                Some(effort) => {
                    Chip::new(&format!("◐ {effort}"), link(t.magenta)).on_click(UiHit::CycleEffort)
                }
                None => Chip::default(),
            },
            "speed" => {
                let slug = app.effective_model_slug();
                let choices = app.catalog().speed_choices(&slug);
                match speed_badge(choices, app.speed.as_deref(), false, t) {
                    Some(badge) => {
                        Chip::new(&badge.content, badge.style).on_click(UiHit::ToggleFast)
                    }
                    None => Chip::default(),
                }
            }
            "executors" if app.team.on => self.executors(),
            "mode" => self.mode(),
            "folder" => Chip::new(short_cwd_label(&app.cwd), fg(t.yellow)),
            "path" => {
                let home = dirs::home_dir().unwrap_or_default();
                let short = home
                    .to_str()
                    .filter(|home| !home.is_empty())
                    .and_then(|home| app.cwd.strip_prefix(home))
                    .filter(|rest| rest.is_empty() || rest.starts_with('/'));
                let path = short.map_or(app.cwd.clone(), |rest| format!("~{rest}"));
                Chip::new(&path, fg(t.yellow))
            }
            "worktree" => match app.git_worktree.as_deref() {
                Some(name) if name == short_cwd_label(&app.cwd) => {
                    Chip::new("⎇ wt", bold(t.yellow))
                }
                Some(name) => Chip::new(&format!("⎇ {name}"), bold(t.yellow)),
                None => Chip::default(),
            },
            "branch" => match app.git_branch.as_deref() {
                Some(branch) => {
                    let mut chip = Chip::new("git:", fg(t.magenta));
                    chip.push(&format!("({branch})"), fg(t.cyan));
                    chip
                }
                None => Chip::default(),
            },
            "context" => {
                let mut chip = self.compaction_state();
                if chip.width > 0 {
                    chip.push(" ", Style::default());
                }
                chip.append(self.context_gauge());
                chip.push(" ", Style::default());
                chip.append(self.context_percent());
                let used = self.context_tokens();
                if used.width > 0 {
                    chip.push(" ", Style::default());
                    chip.append(used);
                }
                if self.compacting() && self.wide {
                    chip.push(" bg", fg(t.cyan));
                }
                chip.on_click(UiHit::OpenContext)
            }
            "context.bar" => self.context_gauge().on_click(UiHit::OpenContext),
            "context.percent" => self.context_percent().on_click(UiHit::OpenContext),
            "context.tokens" => self.context_tokens().on_click(UiHit::OpenContext),
            "context.state" => self.compaction_state().on_click(UiHit::OpenContext),
            "title" => Chip::new(&truncate_display(&app.title, MAX_TITLE_COLS), fg(t.fg_soft)),
            "turns" => count((app.hidden_earlier_turns + app.turns.len()) as u64),
            "cost" if details.session_priced_turns > 0 => {
                Chip::new(&format_usd(details.session_cost_usd), fg(t.yellow))
            }
            "cache" => match details.cached_percent() {
                Some(percent) => Chip::new(&format!("{percent:.0}%"), fg(t.fg_soft)),
                None => Chip::default(),
            },
            "tokens.in" => tokens(details.session_input_tokens),
            "tokens.out" => tokens(details.session_output_tokens),
            "tasks" => count(app.background_tasks.len() as u64),
            "queue" => count(app.queued_prompts.len() as u64),
            "output" => {
                let output = app.bar_outputs.get(&entry.run);
                output.map_or(Chip::default(), |text| Chip::new(text, fg(t.fg_soft)))
            }
            _ => match name.strip_prefix("key.") {
                Some(target) => self.shortcut(target),
                None => self.plugin_item(name),
            },
        }
    }

    fn model_name(&self) -> String {
        let app = self.app;
        let name = app.effective_model_name();
        if app.is_orchestrator() || name.is_empty() {
            return name;
        }
        strip_effort_suffix(&name, shown_effort(app).as_deref())
    }

    /// The keys of a shortcut, or its command if it has none.
    fn shortcut(&self, target: &str) -> Chip {
        let (keys, commands) = (&self.app.settings.shortcuts, &self.app.plugins.commands);
        let command = match target.starts_with('/') {
            true => Some(target),
            false => lookup_builtin_shortcut(target).and_then(|spec| spec.slash_cmd),
        };
        let keys = resolve_shortcut_for_target(target, keys, commands);
        match keys.or(command.map(String::from)) {
            Some(text) => Chip::new(&text, Style::default().fg(self.app.theme.fg_soft))
                .on_click(UiHit::Run(target.into())),
            None => Chip::default(),
        }
    }

    fn plugin_item(&self, name: &str) -> Chip {
        let Some(item) = self.app.plugins.items.get(name) else {
            return Chip::default();
        };
        let t = &self.app.theme;
        let mut chip = Chip::default();
        for piece in &item.pieces {
            let style = Style::default().fg(t.fg_soft);
            chip.push(
                &piece.text,
                style.patch(t.style(&piece.style).unwrap_or_default()),
            );
        }
        match &item.click {
            ItemClick::Nothing => chip,
            ItemClick::Target(target) => chip.on_click(UiHit::Run(target.clone())),
            ItemClick::Callback => chip.on_click(UiHit::PluginItem(name.into())),
        }
    }

    /// `→ ◈ [GPT-6 ◐ low] 2 running · 1 needs you`, or `→ ◈ 2 · 1!` where there is little room.
    fn executors(&self) -> Chip {
        let app = self.app;
        let t = &app.theme;
        let fg = |color| Style::default().fg(color);
        let (osc_app, model, effort) = crate::team::executor_label(app);
        let mut chip = Chip::new("→ ", fg(t.muted));
        chip.append(icon_chip(&osc_app, t, self.kitty_enabled));
        if self.wide && !model.is_empty() {
            chip.push(" [", fg(t.orange));
            let name = fg(t.orange).add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
            chip.push(&model, name);
            if let Some(effort) = effort {
                chip.push(&format!(" ◐ {effort}"), fg(t.magenta));
            }
            chip.push("]", fg(t.orange));
        }
        chip = chip.on_click(UiHit::OpenTeam);

        let waiting = app
            .pending_requests
            .iter()
            .filter_map(|r| r.asked_by.as_ref())
            .map(|by| by.session_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        let running = app
            .team
            .count(|s| matches!(s, WorkerState::Running | WorkerState::Queued));
        if running > 0 {
            let text = match self.wide {
                true => format!(" {running} running"),
                false => format!(" {running}"),
            };
            chip.push(&text, fg(t.green));
        }
        if let Some(first) = waiting.first() {
            let before = if running > 0 { " · " } else { " " };
            let text = match self.wide {
                true => format!("{before}{} needs you", waiting.len()),
                false => format!("{before}{}!", waiting.len()),
            };
            let style = fg(t.yellow).add_modifier(Modifier::BOLD);
            chip.append(Chip::new(&text, style).on_click(UiHit::OpenSubagent(first.to_string())));
        }
        // Harnesses at work besides the usual one.
        let mut others = std::collections::BTreeMap::new();
        for worker in app.team.workers.iter().filter(|w| w.state().is_active()) {
            if worker.app.osc_app != osc_app {
                *others.entry(worker.app.osc_app.as_str()).or_insert(0) += 1;
            }
        }
        for (harness, count) in others {
            chip.push(" ", Style::default());
            chip.append(icon_chip(harness, t, self.kitty_enabled));
            chip.push(&format!(" {count}"), fg(t.green));
        }
        chip
    }

    /// What the agent may do without asking.
    fn mode(&self) -> Chip {
        let app = self.app;
        let t = &app.theme;
        let mode = app.permission_mode();
        let muted = Style::default().fg(t.muted);
        let name = |color| {
            let style = Style::default().fg(color);
            style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        };
        let mut chip = Chip::default();
        if app.is_lifted() {
            chip.push("BYPASS ALL", name(t.red));
            chip.push(&format!(" ({})", mode.label()), muted);
        } else if app.mode_next_turn {
            chip.push("→ ", muted);
            chip.push(mode.label(), name(mode_color(mode, t)));
            chip.push(" next turn", muted);
        } else {
            chip.push(mode.label(), name(mode_color(mode, t)));
        }
        chip.on_click(UiHit::OpenMode)
    }

    fn compacting(&self) -> bool {
        self.app.bg_compaction.is_active() || self.app.activity == ActivityState::Compacting
    }

    fn compaction_state(&self) -> Chip {
        let t = &self.app.theme;
        let bold = |color| Style::default().fg(color).add_modifier(Modifier::BOLD);
        if self.compacting() {
            Chip::new(self.app.spinner_glyph(), bold(t.cyan))
        } else if self.app.bg_compaction == BackgroundCompactionState::Ready {
            Chip::new("✓", bold(t.green))
        } else {
            Chip::default()
        }
    }

    /// How full the context is, 0 to 1.
    fn context_share(&self) -> Option<f64> {
        let window = self.app.context_window.filter(|window| *window > 0)?;
        Some((self.app.used_tokens? as f64 / window as f64).min(1.0))
    }

    fn context_color(&self) -> ratatui::style::Color {
        let t = &self.app.theme;
        let warn_at = self.app.compact_at_percent().map_or(75.0, f64::from);
        match self.context_share().map(|share| (share * 100.0).round()) {
            Some(percent) if percent >= 90.0 => t.red,
            Some(percent) if percent >= warn_at => t.yellow,
            _ => t.green,
        }
    }

    /// Ten cells in steps of an eighth, with a line where the context is compacted if that is known.
    fn context_gauge(&self) -> Chip {
        const CELLS: usize = 10;
        const PARTS: [char; 8] = [' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉'];
        let app = self.app;
        let t = &app.theme;
        let eighths = match self.context_share() {
            Some(share) if share > 0.0 => (share * 80.0).round().clamp(1.0, 80.0) as usize,
            _ => 0,
        };
        let filled = Style::default().fg(self.context_color());
        let empty = Style::default().fg(t.empty_bar);
        let cells: Vec<(char, Style)> = (0..CELLS)
            .map(|cell| match eighths.saturating_sub(cell * 8) {
                0 => ('░', empty),
                part => (PARTS.get(part).copied().unwrap_or('█'), filled),
            })
            .collect();
        let mut chip = Chip::default();
        let push = |chip: &mut Chip, cells: &[(char, Style)]| {
            for run in cells.chunk_by(|a, b| a.1 == b.1) {
                chip.push(&run.iter().map(|c| c.0).collect::<String>(), run[0].1);
            }
        };
        let Some(compact_at) = app.compact_at_percent() else {
            push(&mut chip, &cells);
            return chip;
        };
        let marker = (usize::from(compact_at) * CELLS + 50) / 100;
        let (before, after) = cells.split_at(marker.clamp(1, CELLS));
        push(&mut chip, before);
        let config = app.current_compaction_config();
        let line = match config.background_compaction || config.auto_compact_percent.is_some() {
            true => Style::default().fg(t.cyan).add_modifier(Modifier::BOLD),
            false => Style::default().fg(t.muted),
        };
        chip.push("│", line);
        push(&mut chip, after);
        chip
    }

    fn context_percent(&self) -> Chip {
        let text = match self.context_share().map(|share| (share * 100.0).round()) {
            Some(0.0) if self.app.used_tokens > Some(0) => "<1%".to_string(),
            Some(percent) => format!("{percent}%"),
            None => "—".to_string(),
        };
        let style = Style::default().fg(self.context_color());
        Chip::new(&text, style.add_modifier(Modifier::UNDERLINED))
    }

    fn context_tokens(&self) -> Chip {
        let Some(used) = self.app.used_tokens else {
            return Chip::default();
        };
        let used = format_tok_short(used);
        let text = match self.app.context_window.filter(|window| *window > 0) {
            Some(window) => format!("({used}/{})", format_tok_short(window)),
            None => format!("({used})"),
        };
        Chip::new(&text, Style::default().fg(self.app.theme.muted))
    }

    /// The text of an entry with its items filled in, or None if there is nothing to show. Names give
    /// way first if it would not fit into `width`.
    fn entry(&self, entry: &BarEntry, width: usize) -> Option<Chip> {
        enum Piece {
            Text(String, Style),
            Item(Chip),
            Nothing,
        }
        let t = &self.app.theme;
        let style = |words: &str| t.style(words).unwrap_or_default();
        let plain = Style::default().fg(t.muted).patch(style(&entry.color));
        let mut text_style = plain;
        let mut pieces = Vec::new();
        let mut names = Vec::new();
        for part in parse_text(entry.shown_text()) {
            match part {
                Part::Text(text) => pieces.push(Piece::Text(text, text_style)),
                Part::Style(words) => text_style = plain.patch(style(&words)),
                Part::Item { name, style: words } => {
                    let mut chip = self.draw(&name, entry);
                    let own = match words.is_empty() {
                        true => &entry.color,
                        false => &words,
                    };
                    chip.patch(style(own));
                    if LONG_ITEMS.contains(&name.as_str()) {
                        names.push(pieces.len());
                    }
                    pieces.push(match chip.width {
                        0 => Piece::Nothing,
                        _ => Piece::Item(chip),
                    });
                }
            }
        }
        let has_items = pieces.iter().any(|p| !matches!(p, Piece::Text(..)));
        let shows_one = pieces.iter().any(|p| matches!(p, Piece::Item(_)));
        if has_items && !shows_one {
            return None;
        }

        let width_of = |piece: &Piece| match piece {
            Piece::Text(text, _) => text.width(),
            Piece::Item(chip) => chip.width,
            Piece::Nothing => 0,
        };
        let total: usize = pieces.iter().map(width_of).sum();
        let mut excess = total.saturating_sub(width);
        for at in names {
            if let Piece::Item(chip) = &mut pieces[at] {
                let before = chip.width;
                chip.cut(before.saturating_sub(excess).max(MIN_NAME_COLS));
                excess = excess.saturating_sub(before - chip.width);
            }
        }

        // An item with nothing to show takes one of the spaces around it along.
        let mut chip = Chip::default();
        let mut after_item = false;
        let mut skip_space = false;
        let mut rest = pieces.into_iter().peekable();
        while let Some(piece) = rest.next() {
            match piece {
                Piece::Text(text, style) => {
                    let short = text.strip_prefix(' ').filter(|_| skip_space);
                    chip.push(short.unwrap_or(&text), style);
                    after_item = false;
                    skip_space = false;
                }
                Piece::Item(item) => {
                    chip.append(item);
                    after_item = true;
                    skip_space = false;
                }
                Piece::Nothing => {
                    let word_follows = match rest.peek() {
                        Some(Piece::Text(text, _)) => text.starts_with(char::is_alphanumeric),
                        Some(_) => true,
                        None => false,
                    };
                    let dropped = !after_item && !word_follows && chip.drop_space();
                    let ends_word = chip.spans.last().is_some_and(|span| {
                        after_item || span.content.ends_with(char::is_alphanumeric)
                    });
                    skip_space |= !dropped && !ends_word;
                }
            }
        }
        chip.cut(width);
        if chip.width == 0 {
            return None;
        }
        if !entry.click.is_empty() {
            chip = chip.on_click(UiHit::Run(entry.click.clone()));
        }
        Some(chip)
    }
}

/// Row, column, columns, and the PNG with its key.
pub type BarIcon = (usize, u16, u16, &'static str, &'static [u8]);

pub struct BarLayout {
    pub lines: Vec<Line<'static>>,
    /// Row, column, columns, and what a click there does.
    pub hits: Vec<(usize, u16, u16, UiHit)>,
    pub icons: Vec<BarIcon>,
}

enum Cell {
    Chip(Chip),
    Fill,
}

#[derive(Default)]
struct Row {
    cells: Vec<Cell>,
    width: usize,
}

impl Row {
    fn has_chip(&self) -> bool {
        self.cells.iter().any(|cell| matches!(cell, Cell::Chip(_)))
    }
}

/// Lays the entries of the bar out in as many rows as they need.
pub fn bar_layout(app: &AppState, width: u16, kitty_enabled: bool) -> BarLayout {
    let settings = &app.settings;
    let wide = usize::from(width) >= settings.bar_narrow_below;
    let items = Items {
        app,
        wide,
        kitty_enabled,
    };
    let separator = match wide {
        true => &settings.bar_separator,
        false => &settings.bar_separator_narrow,
    };
    let muted = Style::default().fg(app.theme.muted);
    // One column stays free at each side.
    let avail = usize::from(width.saturating_sub(2).max(1));
    let mut rows = vec![Row::default()];
    for entry in settings.bar.iter().filter(|entry| entry.min_width <= width) {
        match entry.text.trim() {
            NEWLINE if rows[rows.len() - 1].has_chip() => rows.push(Row::default()),
            NEWLINE => {}
            FILL => {
                let row = rows.last_mut().expect("there is a row");
                row.cells.push(Cell::Fill);
                row.width += 1;
            }
            _ => {
                let Some(chip) = items.entry(entry, avail) else {
                    continue;
                };
                let row = rows.last().expect("there is a row");
                let before = match row.cells.last() {
                    Some(Cell::Chip(_)) => entry.separator.as_ref().unwrap_or(separator),
                    _ => "",
                };
                let before = Chip::new(before, muted);
                if row.has_chip() && row.width + before.width + chip.width > avail {
                    let trailing_fill =
                        matches!(rows.last().unwrap().cells.last(), Some(Cell::Fill));
                    if trailing_fill {
                        let prev = rows.last_mut().expect("there is a row");
                        prev.cells.pop();
                        prev.width = prev.width.saturating_sub(1);
                    }
                    let mut next = Row::default();
                    if trailing_fill && chip.width < avail {
                        next.cells.push(Cell::Fill);
                        next.width = 1;
                    }
                    rows.push(next);
                }
                let row = rows.last_mut().expect("there is a row");
                let needs_sep = matches!(row.cells.last(), Some(Cell::Chip(_)));
                row.width += chip.width;
                if needs_sep {
                    row.width += before.width;
                    row.cells.push(Cell::Chip(before));
                }
                row.cells.push(Cell::Chip(chip));
            }
        }
    }

    let mut layout = BarLayout {
        lines: Vec::new(),
        hits: Vec::new(),
        icons: Vec::new(),
    };
    for (at, row) in rows.into_iter().filter(Row::has_chip).enumerate() {
        let fills = row.cells.iter().filter(|c| matches!(c, Cell::Fill)).count();
        let mut free = avail.saturating_sub(row.width);
        let mut left = fills;
        let mut line = Chip::new(" ", Style::default());
        for cell in row.cells {
            match cell {
                Cell::Chip(chip) => line.append(chip),
                Cell::Fill => {
                    let share = free / left;
                    free -= share;
                    left -= 1;
                    line.push(&" ".repeat(1 + share), Style::default());
                }
            }
        }
        let hits = line.hits.into_iter();
        let hits = hits.map(|(x, w, hit)| (at, x as u16, w as u16, hit));
        layout.hits.extend(hits);
        let icons = line.icons.into_iter();
        let icons = icons.map(|(x, w, key, png)| (at, x as u16, w, key, png));
        layout.icons.extend(icons);
        layout.lines.push(Line::from(line.spans));
    }
    if layout.lines.is_empty() {
        layout.lines.push(Line::from(" "));
    }
    layout
}

/// A line of text with what a click on its parts does: column, columns and hit.
pub type ClickableLine = (Line<'static>, Vec<(u16, u16, UiHit)>);

/// What stands in the lower right corner of the composer.
pub fn composer_corner(app: &AppState, width: u16) -> Option<ClickableLine> {
    let items = Items {
        app,
        wide: usize::from(width) >= app.settings.bar_narrow_below,
        kitty_enabled: false,
    };
    let room = usize::from(width.saturating_sub(CORNER_FRAME_COLS));
    let chip = items.entry(&app.settings.composer_corner, room)?;
    let hits = chip.hits.into_iter();
    let hits = hits.map(|(x, w, hit)| (x as u16, w as u16, hit)).collect();
    Some((Line::from(chip.spans), hits))
}

/// What an entry shows on a terminal of `screen` columns, cut to `room` columns.
pub fn entry_preview(
    app: &AppState,
    entry: &BarEntry,
    screen: u16,
    room: usize,
) -> Option<Line<'static>> {
    let items = Items {
        app,
        wide: usize::from(screen) >= app.settings.bar_narrow_below,
        kitty_enabled: false,
    };
    if entry.min_width > screen {
        return None;
    }
    Some(Line::from(items.entry(entry, room)?.spans))
}

/// Whether a click or `{key.…}` may name `target`.
pub fn is_target(target: &str) -> bool {
    action_from_target_id(target).is_some()
}

/// What in the bar does not mean anything, such as an item with a typing mistake.
pub fn bar_problems(app: &AppState) -> Vec<String> {
    let corner = std::iter::once((&app.settings.composer_corner, "composer_corner".to_string()));
    let entries = app.settings.bar.iter().enumerate();
    let mut problems = Vec::new();
    for (entry, place) in entries
        .map(|(at, entry)| (entry, format!("bar[{at}]")))
        .chain(corner)
    {
        let mut say = |problem: String| problems.push(format!("{place}: {problem}"));
        let mut check_style = |words: &str| {
            if let Err(e) = app.theme.style(words) {
                say(e);
            }
        };
        check_style(&entry.color);
        let parts = match entry.text.trim() {
            FILL | NEWLINE => Vec::new(),
            _ => parse_text(entry.shown_text()),
        };
        for part in &parts {
            if let Part::Style(words) | Part::Item { style: words, .. } = part {
                check_style(words);
            }
        }
        for part in &parts {
            let Part::Item { name, .. } = part else {
                continue;
            };
            let known = match name.strip_prefix("key.") {
                Some(target) => is_target(target),
                None => {
                    BAR_ITEMS.iter().any(|(item, _)| item == name) || app.plugins.owns_item(name)
                }
            };
            if !known {
                say(match format!("{{{name}}}").as_str() {
                    sign @ (FILL | NEWLINE) => format!("{sign} has to be an entry of its own"),
                    item => format!("there is no item {item}"),
                });
            }
            if name == "output" && entry.run.is_empty() {
                say("{output} needs `run`".into());
            }
        }
        if has_open_brace(&entry.text) {
            say("a { does not close. For the sign itself write {{".into());
        }
        if !entry.click.is_empty() && !is_target(&entry.click) {
            say(format!("click: there is no {}", entry.click));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::plugins::{Piece, PluginInfo, PluginItem};
    use serde_json::json;

    /// A session with something to show in every part of the default bar.
    fn app() -> AppState {
        let mut app = AppState::new("/tmp/eixo".into(), "codex".into(), "codex".into());
        app.model_name = Some("GPT-6.2-Sol (low)".into());
        app.effort = Some("low".into());
        app.git_branch = Some("main".into());
        app.git_worktree = Some("wt-ui".into());
        app.used_tokens = Some(18_800);
        app.context_window = Some(475_000);
        app.auto_compact_threshold = Some(332_500);
        show_item(
            &mut app,
            "usage",
            "5h 19%",
            ItemClick::Target("/usage".into()),
        );
        app
    }

    fn show_item(app: &mut AppState, name: &str, text: &str, click: ItemClick) {
        let pieces = vec![Piece {
            text: text.into(),
            style: "cyan underline".into(),
        }];
        app.plugins
            .items
            .insert(name.into(), PluginItem { pieces, click });
        app.plugins.list.push(PluginInfo {
            name: name.into(),
            enabled: true,
            ..Default::default()
        });
    }

    fn rows(app: &AppState, width: u16) -> Vec<String> {
        let bar = bar_layout(app, width, false);
        bar.lines.iter().map(|line| line.to_string()).collect()
    }

    /// The only row, without the free column at its left.
    fn row(app: &AppState, width: u16) -> String {
        let rows = rows(app, width);
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows[0][1..].to_string()
    }

    fn with_bar(app: &mut AppState, entries: &[&str]) {
        app.settings.bar = entries.iter().map(|text| BarEntry::from(*text)).collect();
    }

    fn span<'a>(bar: &'a BarLayout, text: &str) -> &'a Span<'static> {
        let mut spans = bar.lines.iter().flat_map(|line| &line.spans);
        let found = spans.find(|span| span.content.as_ref() == text);
        found.unwrap_or_else(|| panic!("no {text:?} in {:?}", bar.lines))
    }

    #[test]
    fn the_default_bar_shows_the_session_wide_and_narrow() {
        let app = app();
        let wide = row(&app, 160);
        assert_eq!(wide.width(), 158, "{wide:?}");
        assert!(
            wide.starts_with(
                "◈ [GPT-6.2-Sol ◐ low]  │  eixo ⎇ wt-ui git:(main)  │  \
                 ▍░░░░░░│░░░ 4% (18.8k/475k)  │  5h 19%  "
            ),
            "{wide:?}"
        );
        assert!(wide.ends_with(" [?]"), "{wide:?}");
        let narrow = rows(&app, 46);
        assert!(narrow.len() >= 2 && narrow.len() <= 4, "{narrow:?}");
        assert!(narrow.iter().all(|row| row.width() <= 46), "{narrow:?}");
        assert_eq!(narrow[0], " ◈ [GPT-6.2-Sol ◐ low]");
        assert!(
            narrow[2].contains(" · 5h 19%") && narrow[2].ends_with(" [?]"),
            "{narrow:?}"
        );

        let hits = bar_layout(&app, 160, false).hits;
        let place = |hit: UiHit| {
            let found = hits.iter().find(|(.., own)| *own == hit);
            let (row, x, width, _) = found.unwrap_or_else(|| panic!("no {hit:?}"));
            (*row, *x, x + width)
        };
        let inside = [
            place(UiHit::OpenHarness),
            place(UiHit::OpenModel),
            place(UiHit::CycleEffort),
            place(UiHit::OpenContext),
            place(UiHit::Run("/usage".into())),
            place(UiHit::Run("help".into())),
        ];
        assert!(
            inside.windows(2).all(|pair| pair[0].2 <= pair[1].1),
            "{inside:?}"
        );
    }

    #[test]
    fn what_a_model_does_not_have_leaves_no_gap() {
        let mut app = app();
        app.auto_compact_threshold = None;
        assert!(row(&app, 160).contains("│  ▍░░░░░░░░░ 4%"));
        app.models = serde_json::from_value(json!([
            { "slug": "plain", "name": "Plain" },
            { "slug": "deep", "name": "Deep", "optionDescriptors": [{
                "id": "effort", "label": "Effort", "type": "select", "role": "reasoning",
                "options": [{ "id": "low", "label": "Low", "isDefault": true }]
            }]}
        ]))
        .unwrap();
        app.model = "plain".into();
        app.model_name = Some("Plain".into());
        app.option_descriptors.clear();
        let bar = bar_layout(&app, 160, false);
        assert!(
            bar.lines[0].to_string().starts_with(" ◈ [Plain]  │"),
            "{:?}",
            bar.lines[0]
        );
        assert!(!bar.hits.iter().any(|(.., hit)| *hit == UiHit::CycleEffort));
        // The default of a model shows until the user picks another.
        app.model = "deep".into();
        app.model_name = Some("Deep".into());
        app.effort = None;
        assert!(row(&app, 160).starts_with("◈ [Deep ◐ low]  │"));
        app.models.clear();
        app.option_descriptors = serde_json::from_value(
            json!([{ "id": "fastMode", "label": "Fast", "type": "boolean" }]),
        )
        .unwrap();
        app.speed = Some("fast".into());
        let bar = bar_layout(&app, 160, false);
        assert!(bar.hits.iter().any(|(.., hit)| *hit == UiHit::ToggleFast));
    }

    #[test]
    fn a_long_model_name_gives_way_to_the_controls() {
        let mut app = app();
        app.model_name = Some("Long display name ".repeat(4));
        for kitty in [false, true] {
            let bar = bar_layout(&app, 40, kitty);
            let first = bar.lines[0].to_string();
            assert!(first.width() <= 40, "{first}");
            assert!(first.contains('…') && first.ends_with("◐ low]"), "{first}");
            let inside = |(_, x, w, _): &(usize, u16, u16, UiHit)| x + w <= 40;
            assert!(bar.hits.iter().all(inside), "{:?}", bar.hits);
        }
    }

    #[test]
    fn entries_go_where_the_user_puts_them() {
        let mut app = app();
        with_bar(
            &mut app,
            &[
                "{branch}",
                "{fill}",
                "{model}",
                "{newline}",
                "{mode}",
                "",
                "{queue}",
            ],
        );
        app.settings.composer_corner = "".into();
        let shown = rows(&app, 60);
        assert_eq!(shown[0].width(), 59);
        assert!(shown[0].starts_with(" git:(main)   ") && shown[0].ends_with(" GPT-6.2-Sol"));
        assert_eq!(shown[1..], [" Ask"]);
        assert!(composer_corner(&app, 60).is_none());
        let hits = bar_layout(&app, 60, false).hits;
        assert!(hits.contains(&(1, 1, 3, UiHit::OpenMode)));

        // An empty entry is no reason for a row or a separator.
        with_bar(
            &mut app,
            &["{newline}", "{tasks}", "a", "{title}", "b", "{newline}"],
        );
        app.title.clear();
        assert_eq!(row(&app, 160), "a  │  b");
        with_bar(&mut app, &[]);
        assert_eq!(rows(&app, 160), [" "]);

        // A wrapped right-aligned entry keeps its fill on the new row and leaves no trailing spaces.
        app.settings.bar = vec![
            "a".repeat(38).as_str().into(),
            FILL.into(),
            BarEntry {
                text: "[?]".into(),
                click: "help".into(),
                ..Default::default()
            },
        ];
        let wrapped = rows(&app, 40);
        assert_eq!(wrapped.len(), 2, "{wrapped:?}");
        assert_eq!(wrapped[0], format!(" {}", "a".repeat(38)));
        assert!(wrapped[1].ends_with(" [?]"), "{wrapped:?}");
        assert_eq!(wrapped[1].width(), 39, "{wrapped:?}");
    }

    #[test]
    fn entries_have_a_color_a_click_and_a_separator() {
        let mut app = app();
        app.settings.bar = vec![
            "a {branch:red bold} {:magenta}b".into(),
            BarEntry {
                separator: Some(" + ".into()),
                color: "green".into(),
                click: "/status".into(),
                ..BarEntry::from("c {branch}")
            },
            BarEntry {
                min_width: 100,
                ..BarEntry::from("only wide")
            },
        ];
        let bar = bar_layout(&app, 99, false);
        assert_eq!(bar.lines[0].to_string(), " a git:(main) b + c git:(main)");
        let t = &app.theme;
        assert_eq!(span(&bar, "a ").style.fg, Some(t.muted));
        let branch = span(&bar, "git:").style;
        assert_eq!(branch.fg, Some(t.red));
        assert!(branch.add_modifier.contains(Modifier::BOLD));
        assert_eq!(span(&bar, " + ").style.fg, Some(t.muted));
        assert_eq!(span(&bar, "c ").style.fg, Some(t.green));
        let run: Vec<_> = bar.hits.iter().map(|(.., hit)| hit.clone()).collect();
        assert_eq!(run, [UiHit::Run("/status".into())]);
        assert!(rows(&app, 100)[0].ends_with("only wide"));
    }

    #[test]
    fn shortcuts_commands_and_plugins_have_items() {
        let mut app = app();
        app.settings.bar = vec![
            "{key.model} model".into(),
            "{key./status} status".into(),
            "{mine.part}{mine}".into(),
            BarEntry {
                run: "date".into(),
                ..Default::default()
            },
        ];
        show_item(&mut app, "mine", "hey", ItemClick::Callback);
        app.bar_outputs.insert("date".into(), "Thu\x1b[31m".into());
        assert_eq!(
            row(&app, 160),
            "Alt+M model  │  /status status  │  hey  │  Thu"
        );
        app.settings.shortcuts.insert("model".into(), "F2".into());
        let bar = bar_layout(&app, 160, false);
        assert!(bar.lines[0].to_string().starts_with(" F2 model"));
        assert_eq!(bar.hits[0], (0, 1, 2, UiHit::Run("model".into())));
        assert_eq!(bar.hits.last().unwrap().3, UiHit::PluginItem("mine".into()));
        assert_eq!(bar_problems(&app), Vec::<String>::new());
    }

    #[test]
    fn mistakes_in_the_bar_are_named() {
        let mut app = app();
        app.settings.bar = vec![
            "{modle}".into(),
            "{model:purpel}".into(),
            "{key.modle}".into(),
            "{output}".into(),
            BarEntry {
                click: "nothing".into(),
                ..BarEntry::from("x")
            },
            "{model".into(),
            "{fill}{mode}".into(),
            "{usage.part}".into(),
        ];
        let problems = bar_problems(&app);
        assert_eq!(problems.len(), 7, "{problems:#?}");
        for (at, word) in [
            "modle", "purpel", "modle", "output", "nothing", "close", "own",
        ]
        .iter()
        .enumerate()
        {
            let problem = &problems[at];
            assert!(
                problem.starts_with(&format!("bar[{at}]")) && problem.contains(word),
                "{problem}"
            );
        }
    }

    #[test]
    fn the_context_says_when_it_is_compacted() {
        let mut app = app();
        with_bar(&mut app, &["{context}"]);
        app.bg_compaction = BackgroundCompactionState::Preparing;
        let shown = row(&app, 160);
        assert!(
            shown.starts_with(app.spinner_glyph()) && shown.ends_with(" bg"),
            "{shown}"
        );
        app.bg_compaction = BackgroundCompactionState::Ready;
        assert!(row(&app, 160).starts_with("✓ "));
        app.bg_compaction = BackgroundCompactionState::Idle;
        app.used_tokens = Some(470_000);
        let bar = bar_layout(&app, 160, false);
        assert_eq!(span(&bar, "99%").style.fg, Some(app.theme.red));
        app.context_window = None;
        app.used_tokens = None;
        assert!(row(&app, 160).ends_with(" —"));
    }

    #[test]
    fn harness_icons_take_their_columns_with_and_without_kitty() {
        let mut app = app();
        with_bar(&mut app, &["{harness} {harness.name}"]);
        assert_eq!(row(&app, 80), "◈ Codex");
        let bar = bar_layout(&app, 80, true);
        assert!(!bar.lines[0].to_string().contains('◈'));
        let (row, x, cols, key, png) = bar.icons[0];
        assert_eq!((row, x), (0, 1));
        assert!(key.starts_with("icon:codex"));
        assert!(cols >= 2 && png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(bar.hits[0], (0, 1, cols, UiHit::OpenHarness));
    }

    #[test]
    fn nothing_from_outside_controls_the_terminal() {
        let mut app = app();
        app.git_branch = Some("a\x1b]52;c;eA==\x07b\nc".into());
        with_bar(&mut app, &["{branch}", "\x1b[31mx"]);
        app.settings.bar_separator = "\x1b[2J|".into();
        let bar = bar_layout(&app, 80, false);
        let shown = bar.lines[0].to_string();
        assert!(!shown.contains(char::is_control), "{shown:?}");
    }

    #[test]
    fn bottom_bar_never_shows_default_model() {
        let mut app = AppState::new("/tmp/eixo".into(), "codex".into(), "codex".into());
        // Before any model catalog or saved default is known, never show [Default]/[default]/[].
        let empty = row(&app, 160);
        assert!(
            !empty.to_ascii_lowercase().contains("default"),
            "unexpected default in bar: {empty:?}"
        );
        assert!(
            empty.contains("[…]"),
            "expected placeholder ellipsis: {empty:?}"
        );

        // Placeholder model & modelName resolve from saved default.
        app.model = "default".into();
        app.model_name = Some("[Default]".into());
        app.settings.set_default_model(
            "codex",
            None,
            crate::state::settings::HarnessDefaultModel {
                model: "gpt-6-luna".into(),
                effort: Some("high".into()),
                speed: None,
                orchestrator: None,
            },
        );
        let from_saved = row(&app, 160);
        assert!(
            from_saved.contains("[gpt-6-luna ◐ high]"),
            "expected saved default slug and effort: {from_saved:?}"
        );
        assert!(!from_saved.to_ascii_lowercase().contains("default"));

        // Catalog default wins when no saved default exists.
        app.settings.clear_default_model("codex", None);
        app.models = serde_json::from_value(json!([
            { "slug": "plain", "name": "Plain" },
            { "slug": "deep", "name": "Deep", "isDefault": true, "optionDescriptors": [{
                "id": "effort", "label": "Effort", "type": "select", "role": "reasoning",
                "options": [{ "id": "low", "label": "Low", "isDefault": true }]
            }]}
        ]))
        .unwrap();
        let from_catalog = row(&app, 160);
        assert!(
            from_catalog.starts_with("◈ [Deep ◐ low]"),
            "expected catalog default: {from_catalog:?}"
        );
        assert!(!from_catalog.to_ascii_lowercase().contains("default"));

        // Team executor chip also resolves concrete model instead of [default].
        app.team.on = true;
        let with_team = row(&app, 160);
        assert!(
            with_team.contains("→ ◈ [Deep ◐ low]"),
            "expected resolved executor model: {with_team:?}"
        );
        assert!(!with_team.to_ascii_lowercase().contains("default"));
    }
}
