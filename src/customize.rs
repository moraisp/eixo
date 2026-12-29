//! `eixo customize`: says what can be changed and whether what the user, or an agent, wrote is
//! right. It needs no terminal, and no daemon but for what only that one knows (`FROM_DAEMON`). It
//! changes nothing but for `copy` and what plugins do while they start.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Color;
use ratatui::text::Line;
use serde_json::{json, Value};
use unicode_width::UnicodeWidthStr;

use crate::bridge::client::{default_config_dir, default_socket_path, BridgeClient};
use crate::plugins::{built_in_source, find_plugins, PluginHost, Source, BUILT_IN};
use crate::state::app::{AppState, SessionState};
use crate::state::bar::{parse_text, BarEntry, Part, FILL, NEWLINE};
use crate::state::files::{read_if_exists, write_atomic};
use crate::state::plugins::{ItemClick, Piece, PluginCommand, PluginItem};
use crate::state::settings::{deprecated_setting_notice, Settings};
use crate::state::watch::plugins_dir;
use crate::tui::{plugins_log_path, world_of};
use crate::ui::bar::{bar_layout, bar_problems, composer_corner, is_target, BAR_ITEMS};
use crate::ui::keybindings::{
    action_from_target_id, default_combos, Keybindings, BUILTIN_SHORTCUTS,
};
use crate::ui::overlays::{SettingSpec, BINDABLE_SLASH_COMMANDS, SETTINGS_ITEMS};
use crate::ui::text::{one_line, truncate_display};
use crate::ui::theme::{own_themes, themes_dir, Theme, THEME_ROLES};

const HELP: &str = "\
eixo customize: the bottom bar, colors, shortcuts, plugins and all other settings
  eixo customize check           what is wrong with your files, and how the bar looks
  eixo customize list [section]  what there is: items, colors, themes, shortcuts, plugins or settings
  eixo customize list skills     also rules or mcp: what agents get in this folder, and what is off
  eixo customize copy <plugin>   puts a plugin that comes with eixo into your plugins folder
";
const SECTIONS: &[&str] = &[
    "items",
    "colors",
    "themes",
    "shortcuts",
    "plugins",
    "settings",
];
/// Sections that the daemon answers, with its method. They are not in the full list.
const FROM_DAEMON: &[(&str, &str)] = &[
    ("skills", "skills.refreshUsage"),
    ("rules", "rules.list"),
    ("mcp", "mcp.list"),
];
/// Widths at which `check` shows the bar.
const SAMPLE_WIDTHS: [u16; 2] = [120, 60];
const MAX_PLACEHOLDER_COLS: usize = 24;
const MAX_VALUE_COLS: usize = 32;

/// Runs the command and returns the exit code: 1 if something is wrong, 2 if it was called wrongly.
pub fn run(args: &[String]) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (text, code) = match words[..] {
        ["check"] => {
            let report = inspect(&Settings::config_path(), find_plugins());
            let code = i32::from(!report.problems.is_empty());
            (report.text(), code)
        }
        ["list"] => (list(None), 0),
        ["list", section] if SECTIONS.contains(&section) => (list(Some(section)), 0),
        ["list", section] if FROM_DAEMON.iter().any(|(name, _)| *name == section) => {
            match list_from_daemon(section) {
                Ok(text) => (text, 0),
                Err(e) => (
                    format!("error: {e}\n`/{section}` in eixo shows them too\n"),
                    1,
                ),
            }
        }
        ["copy", plugin] => match copy(plugin, &plugins_dir()) {
            Ok(path) => (format!("{path}\n"), 0),
            Err(e) => (format!("error: {e}\n"), 1),
        },
        [] | ["help" | "-h" | "--help"] => (HELP.into(), 0),
        _ => (HELP.into(), 2),
    };
    // Whoever reads this may stop early, as `head` does.
    let _ = match code {
        2 => std::io::stderr().write_all(text.as_bytes()),
        _ => std::io::stdout().write_all(text.as_bytes()),
    };
    code
}

/// Writes the code of a built-in plugin to where it replaces ours, and returns its path.
fn copy(plugin: &str, dir: &Path) -> Result<String, String> {
    let Some(code) = built_in_source(plugin) else {
        let names: Vec<&str> = BUILT_IN.iter().map(|(name, _)| *name).collect();
        let names = names.join(", ");
        return Err(format!("no plugin {plugin} comes with eixo, only {names}"));
    };
    let path = dir.join(format!("{plugin}.lua"));
    for taken in [&path, &dir.join(plugin).join("init.lua")] {
        if taken.exists() {
            return Err(format!("{} is already there", taken.display()));
        }
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    write_atomic(&path, code.as_bytes())?;
    Ok(path.display().to_string())
}

// ---- What there is to look at ----

/// A session as it could be, to show the bar with and to start the plugins in.
fn sample_app(settings: Settings) -> AppState {
    let mut app = AppState::new("/home/you/project".into(), "codex".into(), "codex".into());
    app.settings = settings;
    app.theme = Theme::for_settings(&app.settings, None).0;
    app.session_id = "sample".into();
    app.session_state = SessionState::Live;
    app.title = "Fix the login form".into();
    app.model = "gpt-6-luna".into();
    app.model_name = Some("GPT-6 Luna".into());
    app.effort = Some("high".into());
    app.models = serde_json::from_value(json!([{
        "slug": "gpt-6-luna",
        "name": "GPT-6 Luna",
        "optionDescriptors": [{
            "id": "reasoning_effort", "label": "Effort", "type": "select", "role": "reasoning",
            "options": [{ "id": "low", "label": "Low" }, { "id": "high", "label": "High" }],
        }],
    }]))
    .unwrap_or_default();
    app.git_branch = Some("main".into());
    app.used_tokens = Some(84_000);
    app.context_window = Some(200_000);
    app.hidden_earlier_turns = 7;
    let tokens = &mut app.token_details;
    tokens.session_turns = 7;
    tokens.session_priced_turns = 7;
    tokens.session_input_tokens = 310_000;
    tokens.session_cached_input_tokens = 260_000;
    tokens.session_output_tokens = 12_400;
    tokens.session_cost_usd = 0.42;
    app
}

/// Starts the plugins without doing what they want done, and takes over what they show.
fn start_plugins(app: &mut AppState, sources: Vec<Source>) {
    let mut host = PluginHost::default();
    *host.world() = world_of(app);
    host.load(sources, &app.settings);
    app.plugins = host.board().unwrap_or_default();
}

fn entries(settings: &Settings) -> impl Iterator<Item = &BarEntry> {
    settings.bar.iter().chain([&settings.composer_corner])
}

/// The names of the items in an entry.
fn items_of(entry: &BarEntry) -> Vec<String> {
    if matches!(entry.text.trim(), FILL | NEWLINE) {
        return Vec::new();
    }
    let parts = parse_text(entry.shown_text()).into_iter();
    parts
        .filter_map(|part| match part {
            Part::Item { name, .. } => Some(name),
            _ => None,
        })
        .collect()
}

// ---- check ----

#[derive(Default)]
struct Report {
    problems: Vec<String>,
    /// What may well be meant that way.
    notes: Vec<String>,
    bar: String,
}

impl Report {
    fn text(&self) -> String {
        let mut text = String::new();
        for problem in &self.problems {
            text += &format!("problem: {}\n", one_line(problem));
        }
        if self.problems.is_empty() {
            text += "No problems.\n";
        }
        for note in &self.notes {
            text += &format!("note: {}\n", one_line(note));
        }
        text + &self.bar
    }
}

fn inspect(settings_file: &Path, sources: Vec<Source>) -> Report {
    let mut report = Report::default();
    let (settings, problem) = Settings::load_from(settings_file);
    // Each entry that is not used ends with why in brackets.
    if let Some(problem) = &problem {
        let start = "Settings file: not used: ";
        match problem.strip_prefix(start) {
            Some(bad) => {
                let bad = bad.trim_end_matches(')').split("), ");
                let said = bad.map(|entry| format!("settings.json: not used: {entry})"));
                report.problems.extend(said);
            }
            None => report
                .problems
                .push(format!("{problem}. None of it is used")),
        }
    }
    let file = read_if_exists(settings_file);
    if matches!(file, Ok(None)) {
        let path = settings_file.display();
        let note = format!("{path} is not there yet, so everything is as it comes");
        report.notes.push(note);
    }
    let file = file.ok().flatten();
    let file: Option<Value> = file.and_then(|raw| serde_json::from_slice(&raw).ok());
    let file = file.unwrap_or_default();
    let used = serde_json::to_value(&settings).unwrap_or_default();
    for (name, value) in file.as_object().into_iter().flatten() {
        let problem = match used.get(name) {
            None => {
                if let Some(notice) = deprecated_setting_notice(name) {
                    report
                        .notes
                        .push(format!("settings.json: {name}: {notice}"));
                    continue;
                }
                format!("settings.json: there is no setting {name}")
            }
            // A number out of its range, or a word that is none of those there are.
            Some(used) if used != value && (value.is_number() || value.is_string()) => {
                format!("settings.json: {name}: {value} counts as {used}")
            }
            Some(_) => continue,
        };
        let unread = format!("settings.json: not used: {name} (");
        if !report.problems.iter().any(|p| p.starts_with(&unread)) {
            report.problems.push(problem);
        }
    }
    if std::env::var_os("EIXO_THEME").is_some() {
        let note = "the variable EIXO_THEME is set, so `theme` and themes/ are not looked at";
        report.notes.push(note.into());
    }

    let mut app = sample_app(settings);
    start_plugins(&mut app, sources);
    theme_problems(&app.settings, &mut report.problems);
    // Entries that are not used keep their place, so that `bar[2]` is the same as in the file.
    let used = app.settings.bar.clone();
    if let Some(bar) = file["bar"].as_array() {
        let read = |entry: &Value| serde_json::from_value(entry.clone()).unwrap_or_default();
        app.settings.bar = bar.iter().map(read).collect();
    }
    report.problems.extend(bar_problems(&app));
    app.settings.bar = used;
    let in_bar: Vec<String> = app.settings.bar.iter().flat_map(items_of).collect();
    for name in items_of(&app.settings.composer_corner) {
        if in_bar.contains(&name) {
            let note = format!("{{{name}}} shows twice, in `bar` and in `composer_corner`");
            report.notes.push(note);
        }
    }
    shortcut_problems(&app, &mut report);
    plugin_problems(&app, &mut report);
    hook_problems(&app.settings, &mut report.problems);
    report.bar = show_bar(&mut app);
    report
}

/// What is wrong with the colors in use, and with themes of the user that are not.
/// A hook that cannot start, and a file of switches that cannot be read. Both fail without a word otherwise.
fn hook_problems(settings: &Settings, problems: &mut Vec<String>) {
    let hooks = [
        ("secret_hook", &settings.secret_hook),
        ("open_hook", &settings.open_hook),
        ("background_task_hook", &settings.background_task_hook),
        ("subagent_hook", &settings.subagent_hook),
    ];
    for (name, hook) in hooks {
        let sh = |script: &str, arg: &str| {
            let mut sh = std::process::Command::new("sh");
            sh.args(["-c", script, "sh", arg]);
            let quiet = std::process::Stdio::null;
            sh.stdin(quiet()).stdout(quiet()).stderr(quiet());
            sh.status().is_ok_and(|status| status.success())
        };
        let hook = hook.trim();
        if hook.is_empty() {
            continue;
        }
        if !sh(r#"sh -n -c "$1""#, hook) {
            problems.push(format!(
                "settings.json: {name}: sh cannot read this command"
            ));
            continue;
        }
        // Only a plain word: what the shell has to work out first is not guessed.
        let word = match hook.strip_prefix('\'') {
            Some(rest) => rest.split('\'').next(),
            None => hook.split_whitespace().next(),
        };
        let word = word.unwrap_or_default();
        let is_plain = !word.contains(|c: char| "$`\"\\(){}=;|&<>*?".contains(c));
        let program = match word.strip_prefix("~/") {
            Some(rest) => dirs::home_dir().map(|home| home.join(rest).display().to_string()),
            None => Some(word.to_string()),
        };
        if let Some(program) = program.filter(|_| is_plain) {
            if !sh(r#"command -v "$1""#, &program) {
                let what = format!("{word} is not there, or not executable");
                problems.push(format!("settings.json: {name}: {what}"));
            }
        }
    }
    for name in ["skills.json", "mcp.json", "rules.json"] {
        if let Ok(Some(raw)) = read_if_exists(&default_config_dir().join(name)) {
            if let Err(e) = serde_json::from_slice::<serde_json::Map<String, Value>>(&raw) {
                problems.push(format!("{name}: {e}. None of it is used"));
            }
        }
    }
}

fn theme_problems(settings: &Settings, problems: &mut Vec<String>) {
    let mut add = |found: Vec<String>| {
        for problem in found {
            // Themes that build on the same one all complain about it.
            if !problems.contains(&problem) {
                problems.push(problem);
            }
        }
    };
    add(Theme::for_settings(settings, None).1);
    for theme in own_themes() {
        let settings = Settings {
            theme,
            ..Default::default()
        };
        add(Theme::for_settings(&settings, None).1);
    }
}

/// Reads keys as they are written in the settings.
fn read_keys(text: &str) -> Option<KeyEvent> {
    const NAMES: &[(&str, KeyCode)] = &[
        ("space", KeyCode::Char(' ')),
        ("up", KeyCode::Up),
        ("down", KeyCode::Down),
        ("left", KeyCode::Left),
        ("right", KeyCode::Right),
        ("pageup", KeyCode::PageUp),
        ("pagedown", KeyCode::PageDown),
        ("home", KeyCode::Home),
        ("end", KeyCode::End),
        ("insert", KeyCode::Insert),
        ("backspace", KeyCode::Backspace),
        ("delete", KeyCode::Delete),
        ("tab", KeyCode::Tab),
        ("esc", KeyCode::Esc),
        ("enter", KeyCode::Enter),
    ];
    let mut modifiers = KeyModifiers::NONE;
    let mut key = text.trim();
    // The key itself can be a plus.
    while let Some((word, rest)) = key.split_once('+').filter(|(_, rest)| !rest.is_empty()) {
        modifiers |= match word.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => KeyModifiers::CONTROL,
            "alt" | "option" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return None,
        };
        key = rest.trim_start();
    }
    let lower = key.to_ascii_lowercase();
    let named = NAMES.iter().find(|(name, _)| *name == lower);
    let number = lower.strip_prefix('f').and_then(|n| n.parse().ok());
    let mut chars = key.chars();
    let code = match (named, number, chars.next(), chars.next()) {
        (Some((_, KeyCode::Tab)), ..) if modifiers.contains(KeyModifiers::SHIFT) => {
            KeyCode::BackTab
        }
        (Some((_, code)), ..) => *code,
        (_, Some(n), ..) => KeyCode::F(n),
        (_, _, Some(c), None) => KeyCode::Char(c),
        _ => return None,
    };
    Some(KeyEvent::new(code, modifiers))
}

/// Why a press never matches `keys`.
fn keys_problem(keys: &str) -> Option<String> {
    let Some(event) = read_keys(keys) else {
        return Some(format!(
            "{keys} cannot be read. Write keys like Ctrl+Alt+K, Alt+PageUp, Shift+Tab or F5"
        ));
    };
    if !Keybindings::is_bindable_shortcut(event) {
        return Some(format!(
            "{keys} cannot be a shortcut. It takes Ctrl or Alt, or one of F1 to F12"
        ));
    }
    let right = Keybindings::format_key(event);
    (!right.eq_ignore_ascii_case(keys)).then(|| format!("write {right}, not {keys}"))
}

fn shortcut_problems(app: &AppState, report: &mut Report) {
    let own = &app.settings.shortcuts;
    let commands = &app.plugins.commands;
    let reserved = world_of(app).reserved;
    for (target, keys) in own {
        if action_from_target_id(target).is_none() {
            let problem = format!("shortcuts: there is no target {target}");
            report.problems.push(problem);
        }
        let command = target.split(' ').next().unwrap_or(target);
        let is_ours = commands.iter().any(|c| c.name == command)
            || reserved.contains(&command.trim_start_matches('/'));
        if target.starts_with('/') && !is_ours {
            let note =
                format!("shortcuts: {command} is no command of ours, so the harness gets it");
            report.notes.push(note);
        }
        if let Some(problem) = Some(keys)
            .filter(|k| !k.is_empty())
            .and_then(|k| keys_problem(k))
        {
            report
                .problems
                .push(format!("shortcuts: {target}: {problem}"));
        }
    }

    // The keys that are shown for each target. Further default keys may go to something else.
    let builtin = BUILTIN_SHORTCUTS.iter().map(|spec| spec.id);
    let defaults = builtin.chain(commands.iter().map(|command| command.name.as_str()));
    let defaults = defaults
        .filter(|target| !own.contains_key(*target))
        .filter_map(|target| Some((target, default_combos(target, commands).into_iter().next()?)));
    let written = own
        .iter()
        .map(|(target, keys)| (target.as_str(), keys.clone()));
    let mut by_keys: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (target, keys) in written.chain(defaults) {
        if !keys.is_empty() {
            by_keys
                .entry(keys.to_ascii_uppercase())
                .or_default()
                .push(target);
        }
    }
    for (keys, targets) in by_keys.into_iter().filter(|(_, targets)| targets.len() > 1) {
        let shown = read_keys(&keys).map_or(keys, Keybindings::format_key);
        let (first, others) = (targets[0], targets[1..].join(" and "));
        report.problems.push(format!(
            "shortcuts: {shown} is on {first} and on {others}, and only {first} gets it. \
             Give {others} other keys, or \"\" for none"
        ));
    }
}

fn plugin_problems(app: &AppState, report: &mut Report) {
    for plugin in &app.plugins.list {
        if let Some(error) = &plugin.error {
            let problem = format!("plugin {}: {error}", plugin.name);
            report.problems.push(problem);
        }
    }
    for name in app.settings.plugins.keys() {
        if !app.plugins.list.iter().any(|plugin| plugin.name == *name) {
            let problem = format!("plugins.{name}: there is no such plugin");
            report.problems.push(problem);
        }
    }
    for command in &app.plugins.commands {
        let keys = Some(&command.shortcut).filter(|keys| !keys.is_empty());
        if let Some(problem) = keys.and_then(|keys| keys_problem(keys)) {
            let PluginCommand { plugin, name, .. } = command;
            let problem = format!("plugin {plugin}: shortcut of {name}: {problem}");
            report.problems.push(problem);
        }
    }
    let shown: Vec<String> = entries(&app.settings).flat_map(items_of).collect();
    for (name, item) in &app.plugins.items {
        for piece in &item.pieces {
            if let Err(e) = app.theme.style(&piece.style) {
                report.problems.push(format!("plugin item {{{name}}}: {e}"));
            }
        }
        if let ItemClick::Target(target) = &item.click {
            if !is_target(target) {
                let problem = format!("plugin item {{{name}}}: click: there is no {target}");
                report.problems.push(problem);
            }
        }
        if !shown.contains(name) {
            let note = format!("the item {{{name}}} of a plugin is not in `bar`");
            report.notes.push(note);
        }
    }
}

fn plain(line: &Line) -> String {
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    text.trim_end().to_string()
}

/// The bar as text, wide and narrow. What only turns up later has a placeholder.
fn show_bar(app: &mut AppState) -> String {
    let placeholder = |text: &str| {
        format!(
            "<{}>",
            truncate_display(&one_line(text), MAX_PLACEHOLDER_COLS)
        )
    };
    let mut stand_ins = false;
    for entry in entries(&app.settings).filter(|entry| !entry.run.is_empty()) {
        let text = placeholder(&entry.run);
        app.bar_outputs.insert(entry.run.clone(), text);
        stand_ins = true;
    }
    let names: Vec<String> = entries(&app.settings).flat_map(items_of).collect();
    for name in &names {
        let plugin = name.split('.').next().unwrap_or(name);
        let mut list = app.plugins.list.iter();
        let runs = list.any(|p| p.name == plugin && p.enabled && p.error.is_none());
        if runs && !app.plugins.items.contains_key(name) {
            let text = placeholder(name);
            let item = PluginItem {
                pieces: vec![Piece {
                    text,
                    ..Default::default()
                }],
                ..Default::default()
            };
            app.plugins.items.insert(name.clone(), item);
            stand_ins = true;
        }
    }

    let mut text = String::new();
    for width in SAMPLE_WIDTHS {
        text += &format!("\nThe bar on {width} columns, in a made-up session:\n");
        for line in bar_layout(app, width, false).lines {
            text += &format!("{}\n", plain(&line));
        }
        let corner = composer_corner(app, width).map(|(line, _)| plain(&line));
        let corner = corner.unwrap_or_else(|| "(nothing)".into());
        text += &format!("Corner of the composer: {corner}\n");
    }
    if stand_ins {
        text += "\n<…> stands for the output of a command or an item of a plugin.\n";
    }
    let hidden = hidden_items(app);
    if !hidden.is_empty() {
        let hidden = hidden.join(" ");
        text += &format!("\nWith nothing to show in this session: {hidden}\n");
    }
    text
}

/// The items of the bar that are empty now, as each is when there is nothing to tell.
fn hidden_items(app: &mut AppState) -> Vec<String> {
    let all: Vec<BarEntry> = entries(&app.settings).cloned().collect();
    let bar = app.settings.bar.clone();
    let mut hidden = Vec::new();
    for entry in all {
        for name in items_of(&entry) {
            let text = format!("{{{name}}}");
            app.settings.bar = vec![BarEntry {
                text: text.clone(),
                run: entry.run.clone(),
                ..Default::default()
            }];
            let lines = bar_layout(app, SAMPLE_WIDTHS[0], false).lines;
            if lines.iter().all(|line| plain(line).is_empty()) && !hidden.contains(&text) {
                hidden.push(text);
            }
        }
    }
    app.settings.bar = bar;
    hidden
}

// ---- list ----

/// Rows of a table with aligned columns.
fn table(rows: &[Vec<String>]) -> String {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let width_of = |column: usize| {
        let cells = rows.iter().filter_map(|row| row.get(column));
        cells.map(|cell| cell.width()).max().unwrap_or(0)
    };
    let widths: Vec<usize> = (0..columns).map(width_of).collect();
    let mut text = String::new();
    for row in rows {
        let mut line = String::from("  ");
        for (cell, width) in row.iter().zip(&widths) {
            line += cell;
            line += &" ".repeat(width - cell.width() + 2);
        }
        text += line.trim_end();
        text.push('\n');
    }
    text
}

/// A color as `Theme::color` reads it.
fn color_name(color: Color) -> String {
    match color {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Reset => "default".into(),
        other => {
            let theme = Theme::terminal_ansi();
            let number = (0..=u8::MAX).find(|n| theme.color(&n.to_string()) == Some(other));
            number.map_or("default".into(), |n| n.to_string())
        }
    }
}

fn list(section: Option<&str>) -> String {
    let mut app = sample_app(Settings::load().0);
    start_plugins(&mut app, find_plugins());
    let row = |cells: &[&str]| cells.iter().map(|cell| one_line(cell)).collect::<Vec<_>>();
    let place = |path: std::path::PathBuf| path.display().to_string();
    let files = [
        row(&["settings", &place(Settings::config_path())]),
        row(&["themes", &place(themes_dir().join("<name>.json"))]),
        row(&["plugins", &place(plugins_dir().join("<name>.lua"))]),
        row(&["plugin log", &place(plugins_log_path())]),
    ];
    let mut text = format!("Files\n{}", table(&files));
    let sections = SECTIONS
        .iter()
        .filter(|s| section.is_none_or(|one| one == **s));
    for section in sections {
        let (title, rows) = match *section {
            "items" => ("Items of `bar` and `composer_corner`", list_items(&app)),
            "colors" => ("Color roles, with what they are now", list_colors(&app)),
            "themes" => ("Themes for `theme`", list_themes(&app)),
            "shortcuts" => (
                "Targets of `shortcuts`, `click` and {key.…}",
                list_shortcuts(&app),
            ),
            "plugins" => ("Plugins", list_plugins(&app)),
            _ => (
                "Other settings: key, value, the default if it differs, meaning",
                list_settings(&app.settings),
            ),
        };
        let rows: Vec<Vec<String>> = rows
            .iter()
            .map(|cells| cells.iter().map(|cell| one_line(cell)).collect())
            .collect();
        text += &format!("\n{title}\n{}", table(&rows));
    }
    text
}

fn list_from_daemon(section: &str) -> Result<String, String> {
    let method = FROM_DAEMON.iter().find(|(name, _)| *name == section);
    let (_, method) = method.ok_or("there is no such section")?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let answer = runtime.block_on(async {
        let client = BridgeClient::new(default_socket_path());
        client.connect_or_spawn().await?;
        client.call(method, Some(json!({ "cwd": cwd }))).await
    })?;
    let dir = default_config_dir();
    let (title, file, rows) = match section {
        "skills" => (
            "Skills: name, state, uses, last use, where, notes, file",
            "skills.json",
            skill_rows(&answer),
        ),
        "rules" => (
            "Rules: id, state, bytes, for which sessions and harnesses, description, file",
            "rules/<id>.md",
            rule_rows(&answer),
        ),
        _ => (
            "MCP servers: name, state, whose, what",
            "mcp.json",
            mcp_rows(&answer),
        ),
    };
    let rows: Vec<Vec<String>> = rows
        .iter()
        .map(|cells| cells.iter().map(|cell| one_line(cell)).collect())
        .collect();
    let file = dir.join(file).display().to_string();
    let rows = match rows.is_empty() {
        true => "  none\n".to_string(),
        false => table(&rows),
    };
    Ok(format!("File: {file}\n\n{title}\n{rows}"))
}

fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn words_of(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(text_of)
        .collect()
}

fn skill_rows(answer: &Value) -> Vec<Vec<String>> {
    let skills = answer["skills"].as_array();
    let mut rows: Vec<Vec<String>> = Vec::new();
    for skill in skills.into_iter().flatten() {
        let state = match skill["disabledScope"].as_str() {
            Some("project") => "off here",
            Some(_) => "off",
            None => "on",
        };
        let copies = words_of(&skill["duplicatePaths"]).len();
        let mut notes = Vec::new();
        if copies > 0 {
            let differ = match skill["copiesDiffer"] == true {
                true => ", which differ",
                false => "",
            };
            notes.push(format!("{} copies{differ}", copies + 1));
        }
        if skill["updateAvailable"] == true {
            notes.push("update available".into());
        }
        let whose = match skill["harnessScope"].as_str() {
            Some(harness) => format!("only {harness}"),
            None => words_of(&skill["linkedHarnesses"]).join(" "),
        };
        let last = text_of(&skill["lastUsed"]);
        rows.push(vec![
            text_of(&skill["name"]),
            state.into(),
            format!("{}×", skill["usageCount"].as_u64().unwrap_or_default()),
            last.split('T').next().unwrap_or_default().into(),
            match whose.is_empty() {
                true => text_of(&skill["scope"]),
                false => whose,
            },
            notes.join(", "),
            text_of(&skill["path"]),
        ]);
    }
    for name in words_of(&answer["disabledSkills"]) {
        if !rows.iter().any(|row| row[0] == name) {
            rows.push(vec![name, "off".into(), String::new(), "not found".into()]);
        }
    }
    rows
}

fn rule_rows(answer: &Value) -> Vec<Vec<String>> {
    let row = |rule: &Value| {
        let state = match rule["reason"].as_str() {
            Some(reason) => format!("{}: {reason}", text_of(&rule["state"])),
            None => text_of(&rule["state"]),
        };
        let harnesses = words_of(&rule["harnesses"]).join(" ");
        let place = match rule["builtIn"] == true {
            true => "built in".into(),
            false => text_of(&rule["path"]),
        };
        vec![
            text_of(&rule["id"]),
            state,
            rule["bytes"].to_string(),
            format!("{} {harnesses}", words_of(&rule["sessions"]).join(" ")),
            text_of(&rule["description"]),
            place,
        ]
    };
    answer["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .map(row)
        .collect()
}

/// Arguments, variables, headers and the query of an address can hold keys, so they are left out.
fn mcp_rows(answer: &Value) -> Vec<Vec<String>> {
    let row = |server: &Value| {
        let state = match (server["enabled"] == true, server["deferred"] == true) {
            (false, _) => "off",
            (true, true) => "on, deferred",
            (true, false) => "on",
        };
        let transport = &server["transport"];
        let what = match transport["type"].as_str() {
            Some("stdio") => text_of(&transport["command"]),
            _ => {
                let url = text_of(&transport["url"]);
                let host = url.split("://").nth(1).unwrap_or_default();
                let host = host.split(['/', '?', '#']).next().unwrap_or_default();
                host.rsplit('@').next().unwrap_or_default().to_string()
            }
        };
        vec![
            text_of(&server["name"]),
            state.into(),
            words_of(&server["sources"]).join(" "),
            what,
        ]
    };
    answer["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(row)
        .collect()
}

fn list_items(app: &AppState) -> Vec<Vec<String>> {
    let items = BAR_ITEMS.iter();
    let mut rows: Vec<Vec<String>> = items
        .map(|(name, what)| vec![format!("{{{name}}}"), what.to_string()])
        .collect();
    let what = "Keys of a target, or its command. {key./compact} works too";
    rows.push(vec!["{key.model}".into(), what.into()]);
    for plugin in app.plugins.list.iter().filter(|p| p.enabled) {
        let prefix = format!("{}.", plugin.name);
        let own = app.plugins.items.keys();
        let own = own.filter(|name| **name == plugin.name || name.starts_with(&prefix));
        let mut names: Vec<String> = own.cloned().collect();
        if names.is_empty() {
            // It may only have something to show later.
            names.push(plugin.name.clone());
        }
        let what = format!("Item of the plugin {}, if it has one", plugin.name);
        rows.extend(
            names
                .iter()
                .map(|name| vec![format!("{{{name}}}"), what.clone()]),
        );
    }
    rows.push(vec![
        FILL.into(),
        "Entry of its own: pushes the rest to the right".into(),
    ]);
    rows.push(vec![
        NEWLINE.into(),
        "Entry of its own: starts a new row".into(),
    ]);
    rows
}

fn list_colors(app: &AppState) -> Vec<Vec<String>> {
    let roles = THEME_ROLES.iter();
    let row = |(role, what): &(&str, &str)| {
        let color = app.theme.role(role).map_or(String::new(), color_name);
        let own = match app.settings.colors.contains_key(*role) {
            true => "in `colors`",
            false => "",
        };
        vec![role.to_string(), color, what.to_string(), own.to_string()]
    };
    roles.map(row).collect()
}

fn list_themes(app: &AppState) -> Vec<Vec<String>> {
    let known = [
        (
            "auto",
            "Omarchy's theme if there is one, else the terminal's colors",
        ),
        ("terminal", "The 16 colors of the terminal"),
    ];
    let known = known.map(|(name, what)| (name.to_string(), what.to_string()));
    let own = own_themes().into_iter().map(|name| {
        let path = themes_dir().join(format!("{name}.json"));
        (name, path.display().to_string())
    });
    let row = |(name, what): (String, String)| {
        let mark = if name == app.settings.theme {
            "in use"
        } else {
            ""
        };
        vec![name, what, mark.into()]
    };
    known.into_iter().chain(own).map(row).collect()
}

fn list_shortcuts(app: &AppState) -> Vec<Vec<String>> {
    let own = &app.settings.shortcuts;
    let commands = &app.plugins.commands;
    let builtin = BUILTIN_SHORTCUTS.iter().map(|spec| (spec.id, spec.label));
    let of_plugins = commands
        .iter()
        .map(|c| (c.name.as_str(), c.description.as_str()));
    let mut targets: Vec<(&str, &str)> = builtin
        .chain(BINDABLE_SLASH_COMMANDS.iter().copied())
        .chain(of_plugins)
        .collect();
    for target in own.keys() {
        if !targets.iter().any(|(known, _)| known == target) {
            targets.push((target, "Set by you"));
        }
    }
    let row = |(target, what): (&str, &str)| {
        let keys = match own.get(target) {
            Some(keys) => keys.clone(),
            None => default_combos(target, commands).join(", "),
        };
        let keys = if keys.is_empty() { "-".into() } else { keys };
        vec![target.to_string(), keys, what.to_string()]
    };
    targets.into_iter().map(row).collect()
}

fn list_plugins(app: &AppState) -> Vec<Vec<String>> {
    let row = |plugin: &crate::state::plugins::PluginInfo| {
        let state = match (&plugin.error, plugin.enabled) {
            (_, false) => "off".to_string(),
            (Some(error), _) => format!("error: {error}"),
            (None, _) => "on".to_string(),
        };
        let path = plugin.path.as_ref().map(|path| path.display().to_string());
        let path = path.unwrap_or_else(|| "comes with eixo".into());
        vec![plugin.name.clone(), path, state]
    };
    app.plugins.list.iter().map(row).collect()
}

/// What `/settings` has in its first tab, under the names that the file uses.
fn list_settings(settings: &Settings) -> Vec<Vec<String>> {
    let now = serde_json::to_value(settings).unwrap_or_default();
    let default = serde_json::to_value(Settings::default()).unwrap_or_default();
    let row = |spec: &SettingSpec| {
        let name = match spec.key {
            "background_compaction" => "compaction.<harness>.backgroundCompaction",
            "auto_compact_percent" => "compaction.<harness>.autoCompactPercent",
            "default_model" => "default_models.<harness>",
            key => key,
        };
        let field = name.split('.').next().unwrap_or(name);
        let shown = |value: &Value| truncate_display(&value.to_string(), MAX_VALUE_COLS);
        let own = match now[field] == default[field] {
            true => String::new(),
            false => format!("default {}", shown(&default[field])),
        };
        let what = spec.description.to_string();
        vec![name.to_string(), shown(&now[field]), own, what]
    };
    SETTINGS_ITEMS.iter().map(row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::Effect;
    use crate::state::plugins::{CardInput, CardRow};

    const SKILL: &str = include_str!("../skills/customize-eixo/SKILL.md");
    const PLUGINS: &str = include_str!("../skills/customize-eixo/plugins.md");
    const HOOKS: &str = include_str!("../skills/customize-eixo/hooks.md");

    /// The code blocks of a kind.
    fn blocks<'a>(text: &'a str, kind: &str) -> Vec<&'a str> {
        let start = format!("```{kind}\n");
        let parts = text.split(start.as_str()).skip(1);
        parts
            .map(|part| part.split("```").next().unwrap())
            .collect()
    }

    fn plugin(name: &str, code: &str) -> Source {
        Source {
            name: name.into(),
            code: code.into(),
            ..Default::default()
        }
    }

    fn usage() -> Source {
        plugin("usage", built_in_source("usage").unwrap())
    }

    /// Checks a settings file in a folder of its own. Other tests put broken themes into the shared
    /// one, so what is wrong with those is left out.
    fn check(name: &str, settings: &str, sources: Vec<Source>) -> Report {
        let dir = plugins_dir().join("..").join(format!("check-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, settings).unwrap();
        let mut report = inspect(&path, sources);
        // Other tests put broken themes into the folder that they all share.
        report
            .problems
            .retain(|p| !p.starts_with("theme t-") && !p.starts_with("theme zz-look-"));
        report
    }

    #[test]
    fn what_comes_with_eixo_has_no_problems() {
        let report = check("fresh", "{}", vec![usage()]);
        assert_eq!(report.problems, Vec::<String>::new());
        assert_eq!(report.notes, Vec::<String>::new());
        for shown in ["GPT-6 Luna", "◐ high", "(main)", "42%", "<usage>", "Ask"] {
            assert!(report.bar.contains(shown), "{shown}: {}", report.bar);
        }
        assert!(report.bar.contains("{team}"), "{}", report.bar);

        let twice = check("twice", r#"{"bar": ["{context} {mode}"]}"#, vec![]);
        assert!(twice.notes[0].contains("{mode} shows twice"));
        for spec in BUILTIN_SHORTCUTS {
            for keys in default_combos(spec.id, &[]) {
                assert_eq!(keys_problem(&keys), None);
            }
        }
    }

    #[test]
    fn every_mistake_is_one_line() {
        let settings = json!({
            "bar": [{"run": "date", "evry": 5}, "{modle}", {"run": "git status", "text": "{output}"}],
            "colours": {},
            "colors": {"accent": "blueish"},
            "bar_narrow_below": "x",
            "plugins": {"clock": {}},
            "shortcuts": {
                "find": "Alt+Ctrl+F", "modle": "F5", "stash": "x", "jump": "Hyper+J",
                "/compact": "Ctrl+U", "/review": "Ctrl+M", "diff": "",
            },
        });
        let bad = plugin(
            "bad",
            "\neixo.bar({ { 'x', 'oranje' } }, { click = 'nowhere' })\noops()",
        );
        let report = check("wrong", &settings.to_string(), vec![usage(), bad]);
        let text = report.text();
        for wanted in [
            "settings.json: not used: bar[0] (unknown field `evry`",
            "settings.json: not used: bar_narrow_below (",
            "settings.json: there is no setting colours",
            "colors: accent: blueish is no color",
            "bar[1]: there is no item {modle}",
            "shortcuts: find: write Ctrl+Alt+F, not Alt+Ctrl+F",
            "shortcuts: there is no target modle",
            "shortcuts: stash: x cannot be a shortcut",
            "shortcuts: jump: Hyper+J cannot be read",
            "shortcuts: Ctrl+U is on /compact and on /usage",
            "plugin bad: bad.lua:3:",
            "plugins.clock: there is no such plugin",
            "plugin item {bad}: oranje is no color",
            "plugin item {bad}: click: there is no nowhere",
        ] {
            let found = text.lines().filter(|line| {
                let problem = line.strip_prefix("problem: ");
                problem.is_some_and(|problem| problem.starts_with(wanted))
            });
            assert_eq!(found.count(), 1, "{wanted}\n{text}");
        }
        assert_eq!(report.problems.len(), 14, "{text}");
        assert!(text.contains("note: shortcuts: /review"), "{text}");
        assert!(text.contains("<git status>"), "{text}");

        let settings = json!({
            "toast_duration_secs": 99, "open_fallback": "never", "video_preview_fps": 300,
            "mouse_scroll_lines": 5, "secret_hook": "true", "sticky_prompts": false,
        });
        let report = check("values", &settings.to_string(), vec![usage()]);
        assert_eq!(report.problems.len(), 3, "{:?}", report.problems);
        for wanted in [
            "settings.json: toast_duration_secs: 99 counts as 15",
            "settings.json: open_fallback: \"never\" counts as \"auto\"",
            "settings.json: not used: video_preview_fps (",
        ] {
            let found = report.problems.iter().any(|p| p.starts_with(wanted));
            assert!(found, "{wanted}: {:?}", report.problems);
        }

        let report = check("broken", "{ \"bar\": [], }", vec![usage()]);
        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);

        // It cannot be read, but it is there.
        let report = inspect(&plugins_dir().join(".."), vec![usage()]);
        assert!(report.problems[0].contains("None of it is used"));
        assert_eq!(report.notes, Vec::<String>::new());
    }

    #[test]
    fn legacy_max_visible_bg_tasks_reports_note_without_failing_validation() {
        let dir = default_config_dir().join("customize-legacy-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        let original = r#"{"max_visible_bg_tasks": 4, "bg_terminal_max_lines": 16}"#;
        std::fs::write(&file, original).unwrap();

        let report = inspect(&file, vec![usage()]);
        assert_eq!(report.problems, Vec::<String>::new(), "{}", report.text());
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("max_visible_bg_tasks") && n.contains("delete")),
            "expected actionable deprecation note, got {:?}",
            report.notes
        );
        assert!(report.text().starts_with("No problems.\n"));
        // Validation must never rewrite the user's settings.json.
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);

        // Unknown typos alongside the legacy key are still rejected.
        let with_typo = r#"{"max_visible_bg_tasks": 4, "max_visible_bg_taskz": 2}"#;
        std::fs::write(&file, with_typo).unwrap();
        let typo_report = inspect(&file, vec![usage()]);
        assert_eq!(
            typo_report.problems,
            vec!["settings.json: there is no setting max_visible_bg_taskz"]
        );
        assert!(typo_report
            .notes
            .iter()
            .any(|n| n.contains("max_visible_bg_tasks")));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), with_typo);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_are_read_as_they_are_shown() {
        for keys in [
            "Ctrl++",
            "Ctrl+Alt+K",
            "alt+pageup",
            "Ctrl+Space",
            "F12",
            "Shift+Tab",
        ] {
            assert_eq!(keys_problem(keys), None, "{keys}");
        }
        for keys in [
            "F13", "K", "Ctrl+", "Ctrl+Foo", " F5", "Shift+K", "Esc", "é+K",
        ] {
            assert!(keys_problem(keys).is_some(), "{keys}");
        }
    }

    #[test]
    fn the_list_has_everything_there_is() {
        let text = list(None);
        for (item, _) in BAR_ITEMS {
            assert!(text.contains(&format!("  {{{item}}} ")), "{item}");
        }
        for (role, _) in THEME_ROLES {
            assert!(text.contains(&format!("\n  {role} ")), "{role}");
        }
        for wanted in [
            "{usage}",
            "settings.json",
            "plugins.log",
            "terminal",
            "Ctrl+U",
            "/compact",
        ] {
            assert!(text.contains(wanted), "{wanted}: {text}");
        }
        // Every setting is in the list, or explained in the skill.
        let settings = list(Some("settings"));
        for name in serde_json::to_value(Settings::default())
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
        {
            let listed = [" ", "."].map(|end| format!("\n  {name}{end}"));
            let listed = listed.iter().any(|start| settings.contains(start));
            assert!(listed || SKILL.contains(&format!("`{name}`")), "{name}");
        }
        let one = list(Some("themes"));
        assert!(one.contains("auto") && !one.contains("accent"), "{one}");
        for color in [
            Color::Rgb(1, 2, 3),
            Color::Reset,
            Color::LightRed,
            Color::Indexed(99),
        ] {
            let read = Theme::terminal_ansi().color(&color_name(color));
            assert_eq!(read, Some(color));
        }
    }

    #[test]
    fn a_copy_never_replaces_what_is_there() {
        let dir = plugins_dir().join("../check-copy");
        let _ = std::fs::remove_dir_all(&dir);
        let path = copy("usage", &dir).unwrap();
        let written = std::fs::read_to_string(path).unwrap();
        assert_eq!(Some(written.as_str()), built_in_source("usage"));
        assert!(copy("usage", &dir).unwrap_err().contains("already there"));
        assert!(copy("clock", &dir).unwrap_err().contains("only usage"));
    }

    #[test]
    fn a_hook_that_cannot_start_is_named() {
        let hooks = |hook: &str| {
            let settings = json!({ "open_hook": hook }).to_string();
            check("hook-start", &settings, vec![usage()]).problems
        };
        for fine in [
            "",
            "true {path}",
            "'/bin/sh' -c {action}",
            "FOO=1 nowhere",
            "case {kind} in text) no-such-program ;; esac",
            "\"$HOME/x y\" {path}",
        ] {
            assert_eq!(hooks(fine), Vec::<String>::new(), "{fine}");
        }
        for missing in [
            "no-such-program {path}",
            "~/no/such/file open",
            "'/no such/file' open",
        ] {
            let said = hooks(missing).join("\n");
            assert!(
                said.contains("open_hook") && said.contains("is not there"),
                "{said}"
            );
        }
        assert!(hooks("echo \"open")[0].contains("sh cannot read"));
    }

    #[test]
    fn what_the_daemon_knows_is_listed_without_its_secrets() {
        let skills = skill_rows(&json!({
            "skills": [{
                "name": "a", "disabledScope": "project", "usageCount": 3, "lastUsed": "2026-01-02T03:04:05Z",
                "duplicatePaths": ["/x"], "copiesDiffer": true, "linkedHarnesses": ["agents", "claude"],
                "harnessScope": null, "path": "/a/SKILL.md", "updateAvailable": true,
            }],
            "disabledSkills": ["a", "gone"],
        }));
        let notes = "2 copies, which differ, update available";
        let first = [
            "a",
            "off here",
            "3×",
            "2026-01-02",
            "agents claude",
            notes,
            "/a/SKILL.md",
        ];
        assert_eq!(skills[0], first);
        assert_eq!(skills[1][..2], ["gone", "off"]);
        assert_eq!(skills.len(), 2);

        let rules = rule_rows(&json!({ "rules": [
            { "id": "bad", "state": "error", "reason": "unknown key", "bytes": 9, "path": "/r/bad.md" },
        ] }));
        assert_eq!(rules[0][1], "error: unknown key");

        let servers = mcp_rows(&json!({ "servers": [
            { "name": "s", "enabled": true, "deferred": true, "sources": ["claude"], "transport":
                { "type": "stdio", "command": "npx", "args": ["--key", "SECRET"], "env": { "K": "SECRET" } } },
            { "name": "h", "enabled": false, "sources": ["eixo"], "transport":
                { "type": "http", "url": "https://me:SECRET@example.com/SECRET?k=SECRET", "headers": { "A": "SECRET" } } },
        ] }));
        assert_eq!(servers[0], ["s", "on, deferred", "claude", "npx"]);
        assert_eq!(servers[1], ["h", "off", "eixo", "example.com"]);
    }

    // ---- What the skill says ----

    #[test]
    fn the_skill_leads_to_all_its_files() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/customize-eixo");
        for file in std::fs::read_dir(dir).unwrap() {
            let name = file.unwrap().file_name().into_string().unwrap();
            let link = format!("]({name})");
            let found = name == "SKILL.md" || SKILL.contains(&link) || HOOKS.contains(&link);
            assert!(found, "{name}");
        }
        for (section, _) in FROM_DAEMON {
            let page = include_str!("../skills/customize-eixo/rules-and-skills.md");
            assert!(page.contains(&format!("eixo customize list {section}")));
        }
    }

    #[test]
    fn the_examples_of_hooks_are_right() {
        let examples = blocks(HOOKS, "json");
        assert!(examples.len() >= 4);
        for example in examples {
            let problems = check("hook-examples", example, vec![usage()]).problems;
            // The programs do not have to be on this machine.
            let bad: Vec<_> = problems
                .iter()
                .filter(|p| !p.ends_with("or not executable"))
                .collect();
            assert!(bad.is_empty(), "{example}: {bad:?}");
        }
    }

    #[test]
    fn the_examples_of_settings_and_themes_are_right() {
        let mut themes = 0;
        for (at, example) in [SKILL, PLUGINS]
            .iter()
            .flat_map(|t| blocks(t, "json"))
            .enumerate()
        {
            let read: Value = serde_json::from_str(example).expect(example);
            if read.get("base").is_some() {
                let name = format!("example-{at}");
                std::fs::create_dir_all(themes_dir()).unwrap();
                std::fs::write(themes_dir().join(format!("{name}.json")), example).unwrap();
                let report = check(
                    "theme",
                    &json!({ "theme": name }).to_string(),
                    vec![usage()],
                );
                assert_eq!(report.problems, Vec::<String>::new(), "{example}");
                themes += 1;
                continue;
            }
            let examples = ["clock", "branches"].map(|name| plugin(name, ""));
            let sources = examples.into_iter().chain([usage()]).collect();
            let report = check("example", example, sources);
            assert_eq!(report.problems, Vec::<String>::new(), "{example}");
        }
        assert!(themes > 0);
    }

    #[test]
    fn the_default_bar_and_the_wish_for_the_mode_at_the_end_are_as_written() {
        let read =
            |at: usize| -> Settings { serde_json::from_str(blocks(SKILL, "json")[at]).unwrap() };
        let (default, last) = (read(0), read(1));
        assert_eq!(default, Settings::default());
        assert_eq!(last.bar[..last.bar.len() - 1], default.bar[..]);
        let report = check("mode", blocks(SKILL, "json")[1], vec![usage()]);
        let wide = report.bar.lines().nth(2).unwrap();
        assert!(wide.ends_with("Ask"), "{}", report.bar);
        assert!(report.bar.contains("Corner of the composer: (nothing)"));
    }

    /// Everything that a plugin shows has to be written with styles that there are. Returns its commands.
    fn assert_right(host: &mut PluginHost, code: &str) -> Vec<String> {
        let Some(board) = host.board() else {
            return Vec::new();
        };
        for plugin in &board.list {
            assert_eq!(plugin.error, None, "{code}");
        }
        let theme = Theme::terminal_ansi();
        let mut styles: Vec<String> = Vec::new();
        let mut add = |pieces: &[Piece]| styles.extend(pieces.iter().map(|p| p.style.clone()));
        for item in board.items.values() {
            add(&item.pieces);
        }
        if let Some(card) = &board.card {
            add(std::slice::from_ref(&card.badge));
            for row in &card.rows {
                match row {
                    CardRow::Text(pieces) | CardRow::Field { value: pieces, .. } => add(pieces),
                    CardRow::Gauge { color, .. } => add(&[Piece {
                        style: color.clone(),
                        ..Default::default()
                    }]),
                    CardRow::Heading(_) | CardRow::Divider => {}
                }
            }
        }
        for style in styles {
            assert!(theme.style(&style).is_ok(), "{style}: {code}");
        }
        board.commands.into_iter().map(|c| c.name).collect()
    }

    /// Lets the commands that plugins want to run succeed with two lines of output.
    fn answer(host: &mut PluginHost) {
        for effect in host.take_effects() {
            if let Effect::Run { id, .. } = effect {
                let done = json!({ "code": 0, "stdout": "main\ntopic\n", "stderr": "" });
                host.reply(id, Ok(done));
            }
        }
    }

    #[test]
    fn the_examples_of_plugins_run() {
        let examples: Vec<&str> = [SKILL, PLUGINS]
            .iter()
            .flat_map(|t| blocks(t, "lua"))
            .collect();
        assert!(examples.len() >= 3);
        let (mut cards, mut picks) = (0, 0);
        for code in examples {
            let app = sample_app(Settings::default());
            let mut host = PluginHost::default();
            *host.world() = world_of(&app);
            host.load(vec![plugin("example", code)], &app.settings);
            let commands = assert_right(&mut host, code);

            host.run_timers(std::time::Instant::now() + std::time::Duration::from_secs(86_400));
            let payload = json!({ "status": "completed", "usedTokens": 1 });
            for event in ["turn.completed", "session.changed", "usage.updated"] {
                host.event(event, &payload);
            }
            answer(&mut host);
            assert_right(&mut host, code);
            for command in commands {
                assert!(host.command(&command, ""));
                answer(&mut host);
                host.draw_card();
                let card = host.board().and_then(|board| board.card);
                cards += usize::from(card.is_some());
                let count = card.map_or(0, |card| card.picks.len());
                picks += count;
                host.draw_card();
                assert_right(&mut host, code);
                if count > 0 {
                    host.card_input(CardInput::Pick(0));
                }
            }
            for effect in host.take_effects() {
                if let Effect::Run { id, .. } | Effect::Call { id, .. } = effect {
                    host.reply(id, Err("it did not work".into()));
                }
            }
            host.draw_card();
            host.event("turn.completed", &payload);
            assert_right(&mut host, code);
        }
        assert!(cards > 0 && picks > 0);
    }

    #[test]
    fn the_reference_names_all_that_plugins_have() {
        let code = r#"
            local function names(prefix, from)
              for name, value in pairs(from) do
                print(prefix .. name)
                if type(value) == "table" and name ~= "options" then names(prefix .. name .. ".", value) end
              end
            end
            names("eixo.", eixo)
        "#;
        let mut host = PluginHost::default();
        host.load(vec![plugin("names", code)], &Settings::default());
        let mut found = 0;
        for effect in host.take_effects() {
            let Effect::Log { text, .. } = effect else {
                panic!("{effect:?}");
            };
            assert!(PLUGINS.contains(&format!("`{text}")), "{text}");
            found += 1;
        }
        assert!(found > 20, "{found}");

        let world = world_of(&sample_app(Settings::default()));
        let mut facts = vec![&world.session, &world.harnesses[0]];
        while let Some(fact) = facts.pop() {
            for (name, value) in fact.as_object().into_iter().flatten() {
                assert!(PLUGINS.contains(&format!("`{name}`")), "{name}");
                facts.push(value);
            }
        }
    }
}
