//! Changing the bar, the colors and the plugins, from the tabs of the settings and from /settings.
//! What the tabs show is in `src/ui/overlays/settings_look.rs`.

use super::*;
use crate::state::app::SettingsEdit;
use crate::state::bar::{default_bar, default_composer_corner, BarEntry, FILL, NEWLINE};
use crate::ui::bar::bar_problems;
use crate::ui::overlays::{
    bar_suggestions, draft_at_cursor, edited_field, look_fields, typed_item, LookField,
};
use crate::ui::theme::{own_themes, Theme, THEME_ROLES};

const BUILT_IN_THEMES: [&str; 2] = ["auto", "terminal"];
const RESET_WORDS: [&str; 2] = ["reset", "default"];

// ---- Changes ----

/// Gives the executors the look of the main session.
pub(super) fn share_look(app: &mut AppState) {
    let look = &app.settings;
    for worker in &mut app.team.workers {
        let settings = &mut worker.app.settings;
        settings.bar = look.bar.clone();
        settings.composer_corner = look.composer_corner.clone();
        settings.bar_separator = look.bar_separator.clone();
        settings.bar_separator_narrow = look.bar_separator_narrow.clone();
        settings.bar_narrow_below = look.bar_narrow_below;
        settings.theme = look.theme.clone();
        settings.colors = look.colors.clone();
        worker.app.theme = app.theme.clone();
    }
}

fn save_look(app: &mut AppState, label: &str, value: &str) {
    app.reload_theme();
    share_look(app);
    persist_settings_with_toast(app, label, &truncate_display(value, 60));
}

/// Sets a value from what the user wrote, and saves it. If it is wrong, nothing changes.
fn set_field(app: &mut AppState, field: LookField, text: &str) -> Result<(), String> {
    match field {
        LookField::Entry(_) | LookField::NewEntry(_) | LookField::Corner => {
            set_entry(app, field, text)?
        }
        LookField::Separator => app.settings.bar_separator = unquoted(text).into(),
        LookField::NarrowSeparator => app.settings.bar_separator_narrow = unquoted(text).into(),
        LookField::NarrowBelow => {
            let knob = app.settings.knob("bar_narrow_below");
            let knob = knob.expect("it is one of BAR_KNOBS");
            let parsed = knob.parse(Some(text));
            parsed.map_err(|range| format!("The width is a number {range}"))?;
        }
        LookField::Theme => return set_theme(app, text),
        LookField::Color(_) if text.trim().is_empty() => {
            reset_field(app, field);
            return Ok(());
        }
        LookField::Color(role) => {
            let color = text.trim();
            if app.theme.color(color).is_none() {
                return Err(format!(
                    "{color} is no color. Use a role, #rrggbb, #rgb, 0-255 or default"
                ));
            }
            app.settings.colors.insert(role.into(), color.into());
        }
    }
    let shown = match field {
        LookField::NewEntry(at) => LookField::Entry(at),
        LookField::Separator | LookField::NarrowSeparator => {
            let quoted = format!("\"{}\"", field.text(app));
            save_look(app, &field.label(), &quoted);
            return Ok(());
        }
        field => field,
    };
    let value = shown.text(app);
    save_look(app, &field.label(), &value);
    Ok(())
}

/// `"  |  "` without its quotes, which are there because spaces at the ends are cut off otherwise.
fn unquoted(text: &str) -> &str {
    let inner = text.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
    inner.unwrap_or(text)
}

fn set_entry(app: &mut AppState, field: LookField, line: &str) -> Result<(), String> {
    let entry = BarEntry::from_line(line)?;
    let is_empty = entry.text.is_empty() && entry.run.is_empty();
    let is_sign = [FILL, NEWLINE].contains(&entry.text.trim());
    if is_empty && field != LookField::Corner {
        return Err("An entry needs some text".into());
    }
    if is_sign && field == LookField::Corner {
        return Err(format!("{} is only for the bar", entry.text.trim()));
    }
    let settings = &mut app.settings;
    let before = (settings.bar.clone(), settings.composer_corner.clone());
    let place = match field {
        LookField::Entry(at) if at < settings.bar.len() => {
            settings.bar[at] = entry;
            format!("bar[{at}]: ")
        }
        LookField::Entry(at) | LookField::NewEntry(at) => {
            let at = at.min(settings.bar.len());
            settings.bar.insert(at, entry);
            format!("bar[{at}]: ")
        }
        _ => {
            settings.composer_corner = entry;
            "composer_corner: ".into()
        }
    };
    // Mistakes elsewhere in the bar are not the fault of this entry.
    let problems = bar_problems(app);
    if let Some(problem) = problems.iter().find_map(|p| p.strip_prefix(&place)) {
        (app.settings.bar, app.settings.composer_corner) = before;
        return Err(problem.into());
    }
    Ok(())
}

/// The theme `name` with what is wrong with it. The error says why there is no such theme.
fn try_theme(app: &AppState, name: &str) -> Result<Option<String>, String> {
    if std::env::var_os("EIXO_THEME").is_some() {
        return Err("EIXO_THEME is set and decides the theme".into());
    }
    let settings = crate::state::settings::Settings {
        theme: name.into(),
        ..Default::default()
    };
    let (theme, problems) = Theme::for_settings(&settings, Some(&app.theme));
    let Some(problem) = problems.into_iter().next() else {
        return Ok(None);
    };
    // One that cannot be read is replaced by the default. One with a wrong color can be used.
    let (default, _) = Theme::for_settings(&Default::default(), Some(&app.theme));
    match theme == default {
        true => Err(problem),
        false => Ok(Some(problem)),
    }
}

fn set_theme(app: &mut AppState, name: &str) -> Result<(), String> {
    let name = match name.trim() {
        "" => BUILT_IN_THEMES[0],
        name => name,
    };
    let problem = try_theme(app, name)?;
    app.settings.theme = name.into();
    save_look(app, "Theme", name);
    if let Some(problem) = problem {
        app.set_toast(problem);
    }
    Ok(())
}

/// Goes to the next theme that can be read, or back.
fn step_theme(app: &mut AppState, forward: bool) {
    let mut names: Vec<String> = BUILT_IN_THEMES.map(String::from).to_vec();
    names.extend(own_themes());
    let current = app.settings.theme.clone();
    if !names.contains(&current) {
        names.push(current.clone());
    }
    let len = names.len();
    let at = names.iter().position(|name| *name == current).unwrap_or(0);
    let by = if forward { 1 } else { len - 1 };
    let mut skipped = None;
    for step in 1..len {
        match set_theme(app, &names[(at + step * by) % len]) {
            Ok(()) => break,
            Err(problem) => skipped = Some(problem),
        }
    }
    if let Some(problem) = skipped {
        app.set_toast(problem);
    }
}

/// Removes an entry of the bar, or gives another setting its default.
fn reset_field(app: &mut AppState, field: LookField) {
    let defaults = crate::state::settings::Settings::default();
    let settings = &mut app.settings;
    let label = field.label();
    match field {
        LookField::Entry(at) => {
            if at < settings.bar.len() {
                settings.bar.remove(at);
                save_look(app, &label, "removed");
            }
            return;
        }
        LookField::NewEntry(_) => return,
        LookField::Corner => settings.composer_corner = defaults.composer_corner,
        LookField::Separator => settings.bar_separator = defaults.bar_separator,
        LookField::NarrowSeparator => settings.bar_separator_narrow = defaults.bar_separator_narrow,
        LookField::NarrowBelow => settings.bar_narrow_below = defaults.bar_narrow_below,
        LookField::Theme => settings.theme = defaults.theme,
        LookField::Color(role) => {
            settings.colors.remove(role);
            return save_look(app, &label, "the theme's");
        }
    }
    save_look(app, &label, "default");
}

/// Resets all that is on the tab Bar. The corner too, as an item may have been moved out of it.
fn reset_bar(app: &mut AppState) {
    let defaults = crate::state::settings::Settings::default();
    let settings = &mut app.settings;
    settings.bar = default_bar();
    settings.composer_corner = default_composer_corner();
    settings.bar_separator = defaults.bar_separator;
    settings.bar_separator_narrow = defaults.bar_separator_narrow;
    settings.bar_narrow_below = defaults.bar_narrow_below;
    save_look(app, "Bar", "default");
}

/// Swaps an entry of the bar with the corner, or puts the corner at the end of the bar.
fn move_to_or_from_corner(app: &mut AppState, field: LookField) {
    let settings = &mut app.settings;
    let corner_is_empty = settings.composer_corner == BarEntry::default();
    match field {
        LookField::Entry(at) if at < settings.bar.len() => {
            if [FILL, NEWLINE].contains(&settings.bar[at].text.trim()) {
                app.set_toast("This is only for the bar");
                return;
            }
            std::mem::swap(&mut settings.bar[at], &mut settings.composer_corner);
            if corner_is_empty {
                settings.bar.remove(at);
            }
        }
        LookField::Corner if !corner_is_empty => {
            let entry = std::mem::take(&mut settings.composer_corner);
            settings.bar.push(entry);
            app.overlay_selected = app.settings.bar.len() - 1;
            return save_look(app, "Composer corner", "moved to the end of the bar");
        }
        _ => return,
    }
    let value = LookField::Corner.text(app);
    save_look(app, "Composer corner", &value);
}

/// Turns a plugin on or off. The plugins have to be loaded anew after it.
fn set_plugin(app: &mut AppState, name: &str, on: bool) {
    let plugin = app.settings.plugins.entry(name.into()).or_default();
    plugin.enabled = on;
    if *plugin == Default::default() {
        app.settings.plugins.remove(name);
    }
    let value = if on { "on" } else { "off" };
    persist_settings_with_toast(app, &format!("Plugin {name}"), value);
}

fn toggle_plugin(app: &mut AppState, at: usize, tx: &mpsc::UnboundedSender<InternalMsg>) {
    let Some(plugin) = app.plugins.list.get(at) else {
        return;
    };
    let name = plugin.name.clone();
    set_plugin(app, &name, !app.settings.plugin_enabled(&name));
    let _ = tx.send(InternalMsg::Plugin(PluginMsg::Reload));
}

// ---- /settings ----

/// Runs `/settings <key> <rest>` if it is about the bar, the colors or the plugins.
pub(super) fn run_look_command(key: &str, rest: &str, app: &mut AppState) -> bool {
    let is_reset = RESET_WORDS.contains(&rest);
    let field = match key {
        "bar" => {
            match rest {
                "" => open_settings_modal_tab(app, SettingsTab::Bar),
                _ if is_reset => reset_bar(app),
                _ => app.set_toast("Usage: /settings bar [reset]"),
            }
            return true;
        }
        "plugin" | "plugins" => {
            plugin_command(rest, app);
            return true;
        }
        "theme" | "color" | "colors" if rest.is_empty() => {
            open_settings_modal_tab(app, SettingsTab::Colors);
            return true;
        }
        "color" | "colors" => {
            let (name, value) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let Some((role, _)) = THEME_ROLES.iter().find(|(role, _)| *role == name) else {
                app.set_toast(format!("There is no color role {name}"));
                return true;
            };
            let value = value.trim();
            let field = LookField::Color(role);
            match value {
                "" => say_value(app, field),
                // `default` is a color here, that of the terminal.
                "reset" => reset_field(app, field),
                _ => set_or_say(app, field, value),
            }
            return true;
        }
        _ => match LookField::from_key(key) {
            Some(LookField::Color(_) | LookField::Entry(_) | LookField::NewEntry(_)) | None => {
                return false
            }
            Some(field) => field,
        },
    };
    match rest {
        "" => say_value(app, field),
        "off" | "none" if field == LookField::Corner => set_or_say(app, field, ""),
        _ if is_reset => reset_field(app, field),
        _ => set_or_say(app, field, rest),
    }
    true
}

fn say_value(app: &mut AppState, field: LookField) {
    let value = field.text(app);
    app.set_toast(format!("{}: {value}", field.label()));
}

fn set_or_say(app: &mut AppState, field: LookField, text: &str) {
    if let Err(problem) = set_field(app, field, text) {
        app.set_toast(problem);
    }
}

fn plugin_command(rest: &str, app: &mut AppState) {
    let mut words = rest.split_whitespace();
    let Some(name) = words.next() else {
        return open_settings_modal_tab(app, SettingsTab::Plugins);
    };
    if !app.plugins.list.iter().any(|plugin| plugin.name == name) {
        return app.set_toast(format!("There is no plugin {name}"));
    }
    let wanted = words.next().map(str::to_ascii_lowercase);
    match parse_bool_setting(wanted.as_deref(), app.settings.plugin_enabled(name)) {
        Ok(on) if wanted.is_some() => set_plugin(app, name, on),
        _ => app.set_toast(format!("Usage: /settings plugin {name} <on|off>")),
    }
}

// ---- Editing a text ----

fn start_edit(app: &mut AppState, field: LookField) {
    app.settings_editing_text = Some((field.key(), field.text(app)));
    app.settings_edit = SettingsEdit::default();
    if field.has_items() {
        // The list shows the items now.
        app.overlay_selected = 0;
    }
}

/// Leaves the text, with `field` selected.
fn end_edit(app: &mut AppState, field: LookField) {
    app.settings_editing_text = None;
    app.settings_edit = SettingsEdit::default();
    let at = look_fields(app).iter().position(|f| *f == field);
    app.overlay_selected = at.unwrap_or(app.overlay_selected);
}

/// Puts text at the cursor.
pub(super) fn insert_into_edit(app: &mut AppState, text: &str) {
    let at = draft_at_cursor(app).0.len();
    if let Some((_, draft)) = &mut app.settings_editing_text {
        draft.insert_str(at, text);
    }
    text_changed(app);
}

fn text_changed(app: &mut AppState) {
    app.settings_edit.problem = None;
    if edited_field(app).is_some_and(LookField::has_items) {
        app.overlay_selected = 0;
    }
}

/// Completes the name at the cursor with one of the items on the list.
fn insert_suggestion(app: &mut AppState, at: usize) {
    let Some(found) = bar_suggestions(app).into_iter().nth(at) else {
        return;
    };
    let (before, after) = draft_at_cursor(app);
    let typed = typed_item(before);
    // The rest of a name that is closed already goes as well.
    let is_name = |c: char| c.is_alphanumeric() || "._-/".contains(c);
    let name_ends = after.find(|c| !is_name(c)).unwrap_or(after.len());
    let is_closed = typed.is_some() && after[name_ends..].starts_with('}');
    let old = if is_closed { name_ends + 1 } else { 0 };
    let start = before.len() - typed.map_or(0, |name| name.len() + 1);
    let end = before.len() + old;
    let mut after_cursor = after[old..].chars().count();
    let mut item = format!("{{{}", found.name);
    if !found.is_start || is_closed {
        item.push('}');
    }
    if found.is_start && is_closed {
        after_cursor += 1;
    }
    if let Some((_, draft)) = &mut app.settings_editing_text {
        draft.replace_range(start..end, &item);
    }
    app.settings_edit.after_cursor = after_cursor;
    text_changed(app);
}

fn finish_edit(app: &mut AppState) {
    let (Some(field), Some((_, draft))) = (edited_field(app), app.settings_editing_text.clone())
    else {
        return;
    };
    match set_field(app, field, &draft) {
        Ok(()) => end_edit(
            app,
            match field {
                LookField::NewEntry(at) => LookField::Entry(at),
                field => field,
            },
        ),
        Err(problem) => app.settings_edit.problem = Some(problem),
    }
}

fn on_edit_key(ev: KeyEvent, app: &mut AppState) {
    let is_plain = !ev
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let (before, after) = draft_at_cursor(app);
    let (before_len, last) = (before.len(), before.chars().next_back());
    let (chars_before, next) = (before.chars().count(), after.chars().next());
    let back = app.settings_edit.after_cursor;
    let field = edited_field(app);
    let has_items = field.is_some_and(LookField::has_items);
    match ev.code {
        KeyCode::Esc => {
            let field = match field {
                Some(LookField::NewEntry(at)) => LookField::Entry(at.saturating_sub(1)),
                Some(field) => field,
                None => LookField::Entry(0),
            };
            end_edit(app, field);
        }
        KeyCode::Enter => finish_edit(app),
        KeyCode::Tab if has_items => insert_suggestion(app, app.overlay_selected),
        KeyCode::Up | KeyCode::Down if has_items => {
            let by = if ev.code == KeyCode::Up { -1 } else { 1 };
            app.overlay_selected = step_index(app.overlay_selected, look_row_count(app), by);
        }
        KeyCode::Left if last.is_some() => app.settings_edit.after_cursor = back + 1,
        KeyCode::Right => app.settings_edit.after_cursor = back.saturating_sub(1),
        KeyCode::Home => app.settings_edit.after_cursor = back + chars_before,
        KeyCode::End => app.settings_edit.after_cursor = 0,
        KeyCode::Char('u') if ev.modifiers.contains(KeyModifiers::CONTROL) => {
            if let Some((_, draft)) = &mut app.settings_editing_text {
                draft.clear();
            }
            app.settings_edit.after_cursor = 0;
            text_changed(app);
        }
        KeyCode::Backspace | KeyCode::Delete => {
            let is_back = ev.code == KeyCode::Backspace;
            let gone = if is_back { last } else { next };
            let (Some(gone), Some((_, draft))) = (gone, &mut app.settings_editing_text) else {
                return;
            };
            if is_back {
                draft.remove(before_len - gone.len_utf8());
            } else {
                draft.remove(before_len);
                app.settings_edit.after_cursor = back - 1;
            }
            text_changed(app);
        }
        KeyCode::Char(c) if is_plain => insert_into_edit(app, &c.to_string()),
        _ => {}
    }
}

// ---- Keys and clicks ----

/// Handles a key press on the tabs Bar, Colors and Plugins.
pub(super) fn on_look_key(
    ev: KeyEvent,
    app: &mut AppState,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    if app.settings_editing_text.is_some() {
        return on_edit_key(ev, app);
    }
    let reset_asked = std::mem::take(&mut app.settings_edit).reset_asked;
    let is_plain = !ev
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    let is_shifted = ev.modifiers.contains(KeyModifiers::SHIFT);
    let count = look_row_count(app);
    // The settings may have become shorter in the meantime.
    app.overlay_selected = app.overlay_selected.min(count.saturating_sub(1));
    let field = look_fields(app).get(app.overlay_selected).copied();
    let on_bar = app.settings_tab == SettingsTab::Bar;
    match ev.code {
        KeyCode::Esc => app.close_overlay(),
        KeyCode::Tab | KeyCode::BackTab => {
            let next = app.settings_tab.step(ev.code == KeyCode::Tab);
            open_settings_modal_tab(app, next);
        }
        KeyCode::Up if on_bar && is_shifted => move_entry(app, field, -1),
        KeyCode::Down if on_bar && is_shifted => move_entry(app, field, 1),
        KeyCode::Up => app.overlay_selected = step_index(app.overlay_selected, count, -1),
        KeyCode::Down => app.overlay_selected = step_index(app.overlay_selected, count, 1),
        KeyCode::Enter => match (app.settings_tab, field) {
            (SettingsTab::Plugins, _) => toggle_plugin(app, app.overlay_selected, tx),
            (_, Some(LookField::Theme)) => step_theme(app, true),
            (_, Some(field)) => start_edit(app, field),
            _ => {}
        },
        KeyCode::Char(' ') if app.settings_tab == SettingsTab::Plugins => {
            toggle_plugin(app, app.overlay_selected, tx)
        }
        KeyCode::Left | KeyCode::Right => {
            let forward = ev.code == KeyCode::Right;
            match field {
                Some(LookField::Theme) => step_theme(app, forward),
                Some(LookField::NarrowBelow) => {
                    if let Some(knob) = app.settings.knob("bar_narrow_below") {
                        knob.step(if forward { 1 } else { -1 });
                    }
                    let value = LookField::NarrowBelow.text(app);
                    save_look(app, &LookField::NarrowBelow.label(), &value);
                }
                _ => {}
            }
        }
        KeyCode::Delete => {
            if let Some(field) = field {
                reset_field(app, field);
            }
        }
        KeyCode::Char(c) if on_bar && is_plain => match (c, field) {
            ('K', _) => move_entry(app, field, -1),
            ('J', _) => move_entry(app, field, 1),
            ('n', Some(LookField::Entry(at))) => start_edit(app, LookField::NewEntry(at + 1)),
            ('n', _) => start_edit(app, LookField::NewEntry(app.settings.bar.len())),
            ('d', Some(field)) => reset_field(app, field),
            ('m', Some(field)) => move_to_or_from_corner(app, field),
            ('r', _) if reset_asked => reset_bar(app),
            ('r', _) => app.settings_edit.reset_asked = true,
            _ => {}
        },
        KeyCode::Char(c) if is_plain && app.settings_tab == SettingsTab::Colors => {
            app.overlay_query.push(c);
            app.overlay_selected = 0;
        }
        KeyCode::Backspace if app.settings_tab == SettingsTab::Colors => {
            app.overlay_query.pop();
            app.overlay_selected = 0;
        }
        _ => {}
    }
}

fn move_entry(app: &mut AppState, field: Option<LookField>, by: isize) {
    let Some(LookField::Entry(at)) = field else {
        return;
    };
    let to = step_index(at, app.settings.bar.len(), by);
    if to == at {
        return;
    }
    app.settings.bar.swap(at, to);
    app.overlay_selected = to;
    save_look(app, "Bar", &format!("entry {} is now {}", at + 1, to + 1));
}

/// A click on a row. It selects, and a click on what is selected changes it. Plugins have a check
/// box, so there the first click is enough.
pub(super) fn on_look_click(
    at: usize,
    selected_before: usize,
    app: &mut AppState,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    match edited_field(app) {
        Some(field) if field.has_items() => return insert_suggestion(app, at),
        Some(_) => app.settings_editing_text = None,
        None if app.settings_tab == SettingsTab::Plugins || at == selected_before => {
            let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            return on_look_key(enter, app, tx);
        }
        None => {}
    }
    app.settings_edit = SettingsEdit::default();
}
