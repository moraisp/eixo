use std::collections::{BTreeMap, HashMap};
use std::fs;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::bridge::client::default_config_dir;
use crate::state::plugins::PluginCommand;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    OpenHarness,
    OpenModel,
    CycleEffort,
    ToggleFast,
    CycleMode,
    ToggleFoldAll,
    ToggleTurnFold,
    PrevPrompt,
    NextPrompt,
    OpenTurnJump,
    OpenFind,
    OpenDocDiff,
    ToggleBgTerminal,
    OpenHelp,
    PasteImage,
    CopyOrCancel,
    CutSelection,
    InsertNewline,
    StashDraft,
    SelectAll,
    OpenEditor,
    Quit,
    InterruptOrClose,
    SlashCommand(String),
}

#[derive(Debug, Clone, Copy)]
pub struct BuiltinShortcutSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub default_combo: &'static str,
    pub alt_default_combos: &'static [&'static str],
    pub slash_cmd: Option<&'static str>,
}

/// Single source of truth for built-in TUI actions and their default shortcuts.
pub const BUILTIN_SHORTCUTS: &[BuiltinShortcutSpec] = &[
    BuiltinShortcutSpec {
        id: "harness",
        label: "Switch harness",
        default_combo: "Alt+A",
        alt_default_combos: &[],
        slash_cmd: Some("/harness"),
    },
    BuiltinShortcutSpec {
        id: "model",
        label: "Model, effort & speed picker",
        default_combo: "Alt+M",
        alt_default_combos: &["Ctrl+M"],
        slash_cmd: Some("/model"),
    },
    BuiltinShortcutSpec {
        id: "effort",
        label: "Cycle reasoning effort",
        default_combo: "Alt+E",
        alt_default_combos: &[],
        slash_cmd: Some("/effort"),
    },
    BuiltinShortcutSpec {
        id: "fast",
        label: "Toggle fast / ultrafast speed",
        default_combo: "Alt+F",
        alt_default_combos: &[],
        slash_cmd: Some("/fast"),
    },
    BuiltinShortcutSpec {
        id: "mode",
        label: "Next permission mode",
        default_combo: "Shift+Tab",
        alt_default_combos: &[],
        slash_cmd: Some("/mode"),
    },
    BuiltinShortcutSpec {
        id: "fold",
        label: "Fold / expand all thoughts & tools",
        default_combo: "Ctrl+T",
        alt_default_combos: &[],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "fold-turn",
        label: "Fold / expand current turn",
        default_combo: "Alt+T",
        alt_default_combos: &[],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "prev-prompt",
        label: "Previous prompt",
        default_combo: "Alt+PageUp",
        alt_default_combos: &["Alt+Up"],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "next-prompt",
        label: "Next prompt",
        default_combo: "Alt+PageDown",
        alt_default_combos: &["Alt+Down"],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "jump",
        label: "Jump to turn",
        default_combo: "Ctrl+G",
        alt_default_combos: &[],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "find",
        label: "Find in thread",
        default_combo: "Ctrl+F",
        alt_default_combos: &[],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "diff",
        label: "Open diff viewer",
        default_combo: "Ctrl+O",
        alt_default_combos: &[],
        slash_cmd: Some("/diff"),
    },
    BuiltinShortcutSpec {
        id: "bg-terminal",
        label: "Toggle background task terminal",
        default_combo: "Alt+B",
        alt_default_combos: &[],
        slash_cmd: Some("/bg"),
    },
    BuiltinShortcutSpec {
        id: "help",
        label: "Shortcuts & command menu",
        default_combo: "Ctrl+H",
        alt_default_combos: &[],
        slash_cmd: Some("/help"),
    },
    BuiltinShortcutSpec {
        id: "stash",
        label: "Stash / restore draft",
        default_combo: "Ctrl+S",
        alt_default_combos: &[],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "paste",
        label: "Paste image, file, or text",
        default_combo: "Ctrl+V",
        alt_default_combos: &["Alt+V", "Ctrl+Shift+V"],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "copy",
        label: "Copy selection (or clear/quit)",
        default_combo: "Ctrl+C",
        alt_default_combos: &["Ctrl+Shift+C"],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "cut",
        label: "Cut selection (or Ctrl+X E editor)",
        default_combo: "Ctrl+X",
        alt_default_combos: &[],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "newline",
        label: "Insert newline in composer",
        default_combo: "Shift+Enter",
        alt_default_combos: &["Alt+Enter"],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "select-all",
        label: "Select all in composer",
        default_combo: "Ctrl+A",
        alt_default_combos: &[],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "editor",
        label: "Open external $EDITOR",
        default_combo: "",
        alt_default_combos: &[],
        slash_cmd: None,
    },
    BuiltinShortcutSpec {
        id: "quit",
        label: "Quit cleanly",
        default_combo: "Ctrl+D",
        alt_default_combos: &[],
        slash_cmd: Some("/exit"),
    },
];

pub fn lookup_builtin_shortcut(id: &str) -> Option<&'static BuiltinShortcutSpec> {
    BUILTIN_SHORTCUTS.iter().find(|s| s.id == id)
}

pub fn canonical_legacy_action_id(name: &str) -> Option<&'static str> {
    match name {
        "harness" => Some("harness"),
        "model" => Some("model"),
        "effort" => Some("effort"),
        "fast" => Some("fast"),
        "mode" => Some("mode"),
        "fold_all" | "fold" => Some("fold"),
        "fold_turn" | "fold-turn" => Some("fold-turn"),
        "prev_prompt" | "prev-prompt" => Some("prev-prompt"),
        "next_prompt" | "next-prompt" => Some("next-prompt"),
        "turn_jump" | "jump" => Some("jump"),
        "find" => Some("find"),
        // It is the command of a plugin now.
        "usage" => Some("/usage"),
        "doc_diff" | "diff" => Some("diff"),
        "bg_terminal" | "bg-terminal" => Some("bg-terminal"),
        "help" => Some("help"),
        "paste_image" | "paste" => Some("paste"),
        "copy" => Some("copy"),
        "cut" => Some("cut"),
        "newline" => Some("newline"),
        "stash" => Some("stash"),
        "select_all" | "select-all" => Some("select-all"),
        "editor" => Some("editor"),
        "quit" => Some("quit"),
        _ => None,
    }
}

pub fn action_from_target_id(id: &str) -> Option<Action> {
    match id {
        "harness" => Some(Action::OpenHarness),
        "model" => Some(Action::OpenModel),
        "effort" => Some(Action::CycleEffort),
        "fast" => Some(Action::ToggleFast),
        "mode" => Some(Action::CycleMode),
        "fold" | "fold_all" => Some(Action::ToggleFoldAll),
        "fold-turn" | "fold_turn" => Some(Action::ToggleTurnFold),
        "prev-prompt" | "prev_prompt" => Some(Action::PrevPrompt),
        "next-prompt" | "next_prompt" => Some(Action::NextPrompt),
        "jump" | "turn_jump" => Some(Action::OpenTurnJump),
        "find" => Some(Action::OpenFind),
        "diff" | "doc_diff" => Some(Action::OpenDocDiff),
        "bg-terminal" | "bg_terminal" => Some(Action::ToggleBgTerminal),
        "help" => Some(Action::OpenHelp),
        "paste" | "paste_image" => Some(Action::PasteImage),
        "copy" => Some(Action::CopyOrCancel),
        "cut" => Some(Action::CutSelection),
        "newline" => Some(Action::InsertNewline),
        "stash" => Some(Action::StashDraft),
        "select-all" | "select_all" => Some(Action::SelectAll),
        "editor" => Some(Action::OpenEditor),
        "quit" => Some(Action::Quit),
        other if other.starts_with('/') && other.len() > 1 => {
            Some(Action::SlashCommand(other.to_string()))
        }
        _ => None,
    }
}

/// The keys that a target has if the user has not set any, the ones to show first.
pub fn default_combos(target_id: &str, commands: &[PluginCommand]) -> Vec<String> {
    let mut combos: Vec<&str> = Vec::new();
    if let Some(spec) = lookup_builtin_shortcut(target_id) {
        combos.push(spec.default_combo);
        combos.extend(spec.alt_default_combos);
    } else if let Some(command) = commands.iter().find(|c| c.name == target_id) {
        combos.push(&command.shortcut);
    }
    let set = combos.into_iter().filter(|combo| !combo.is_empty());
    set.map(String::from).collect()
}

/// Everything that has keys of its own accord. What comes first wins if two have the same.
fn default_targets(commands: &[PluginCommand]) -> impl Iterator<Item = &str> {
    let builtin = BUILTIN_SHORTCUTS.iter().map(|spec| spec.id);
    builtin.chain(commands.iter().map(|command| command.name.as_str()))
}

fn has_combo(combos: &[String], wanted: &str) -> bool {
    combos
        .iter()
        .any(|combo| combo.eq_ignore_ascii_case(wanted))
}

/// Returns the active shortcut combo for a target ID (builtin or `/command`).
pub fn resolve_shortcut_for_target(
    target_id: &str,
    overrides: &BTreeMap<String, String>,
    commands: &[PluginCommand],
) -> Option<String> {
    if let Some(custom) = overrides.get(target_id) {
        let trimmed = custom.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    // A builtin with only alternatives shows none.
    let spec = lookup_builtin_shortcut(target_id);
    if spec.is_some_and(|spec| spec.default_combo.is_empty()) {
        return None;
    }
    default_combos(target_id, commands).into_iter().next()
}

pub fn is_shortcut_customized(target_id: &str, overrides: &BTreeMap<String, String>) -> bool {
    overrides.contains_key(target_id)
}

/// Assigns `combo` to `target_id`, clearing any conflicting binding on another target.
/// Returns the displaced target ID if a conflict was cleared.
pub fn set_shortcut_with_conflict_clear(
    target_id: &str,
    combo: &str,
    overrides: &mut BTreeMap<String, String>,
    commands: &[PluginCommand],
) -> Option<String> {
    let trimmed = combo.trim();
    if trimmed.is_empty() {
        unbind_shortcut(target_id, overrides, commands);
        return None;
    }

    let mut displaced: Option<String> = None;

    // 1. Check existing custom overrides for conflicts.
    let conflicting_override = overrides
        .iter()
        .find(|(k, v)| k.as_str() != target_id && !v.is_empty() && v.eq_ignore_ascii_case(trimmed))
        .map(|(k, _)| k.clone());
    if let Some(other_id) = conflicting_override {
        unbind_shortcut(&other_id, overrides, commands);
        displaced = Some(other_id);
    }

    // 2. Check untouched defaults (including alternate default combos) for conflicts.
    for other in default_targets(commands) {
        if other == target_id || overrides.contains_key(other) {
            continue;
        }
        if has_combo(&default_combos(other, commands), trimmed) {
            overrides.insert(other.to_string(), String::new());
            displaced.get_or_insert(other.to_string());
        }
    }

    // 3. Apply the new binding (or drop override if it matches the default).
    let default = default_combos(target_id, commands).into_iter().next();
    if default.is_some_and(|combo| combo.eq_ignore_ascii_case(trimmed)) {
        overrides.remove(target_id);
    } else {
        overrides.insert(target_id.to_string(), trimmed.to_string());
    }
    displaced
}

pub fn unbind_shortcut(
    target_id: &str,
    overrides: &mut BTreeMap<String, String>,
    commands: &[PluginCommand],
) {
    if default_combos(target_id, commands).is_empty() {
        overrides.remove(target_id);
    } else {
        overrides.insert(target_id.to_string(), String::new());
    }
}

pub fn reset_shortcut(
    target_id: &str,
    overrides: &mut BTreeMap<String, String>,
    commands: &[PluginCommand],
) {
    overrides.remove(target_id);
    let Some(default) = resolve_shortcut_for_target(target_id, overrides, commands) else {
        return;
    };
    let conflicting: Vec<String> = overrides
        .iter()
        .filter(|(k, v)| k.as_str() != target_id && v.eq_ignore_ascii_case(&default))
        .map(|(k, _)| k.clone())
        .collect();
    for other in conflicting {
        unbind_shortcut(&other, overrides, commands);
    }
}

pub struct Keybindings {
    /// Legacy `~/.config/eixo/keybindings.json` overrides (`combo -> action_name`).
    legacy_overrides: HashMap<String, String>,
}

impl Keybindings {
    pub fn load() -> Self {
        let path = default_config_dir().join("keybindings.json");
        let legacy_overrides = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
            .unwrap_or_default();
        Self { legacy_overrides }
    }

    pub fn empty() -> Self {
        Self {
            legacy_overrides: HashMap::new(),
        }
    }

    pub fn format_key(ev: KeyEvent) -> String {
        if matches!(ev.code, KeyCode::BackTab) {
            let mut parts = Vec::new();
            if ev.modifiers.contains(KeyModifiers::CONTROL) {
                parts.push("Ctrl");
            }
            if ev.modifiers.contains(KeyModifiers::ALT) {
                parts.push("Alt");
            }
            parts.push("Shift+Tab");
            return parts.join("+");
        }
        let mut parts: Vec<&str> = Vec::new();
        if ev.modifiers.contains(KeyModifiers::CONTROL) {
            parts.push("Ctrl");
        }
        if ev.modifiers.contains(KeyModifiers::ALT) {
            parts.push("Alt");
        }
        if ev.modifiers.contains(KeyModifiers::SHIFT) {
            parts.push("Shift");
        }
        let key = match ev.code {
            KeyCode::Char(' ') => "Space".into(),
            KeyCode::Char(c) => {
                if ev.modifiers.contains(KeyModifiers::CONTROL)
                    || ev.modifiers.contains(KeyModifiers::ALT)
                {
                    c.to_ascii_uppercase().to_string()
                } else {
                    c.to_string()
                }
            }
            KeyCode::F(n) => format!("F{n}"),
            KeyCode::Up => "Up".into(),
            KeyCode::Down => "Down".into(),
            KeyCode::Left => "Left".into(),
            KeyCode::Right => "Right".into(),
            KeyCode::PageUp => "PageUp".into(),
            KeyCode::PageDown => "PageDown".into(),
            KeyCode::Home => "Home".into(),
            KeyCode::End => "End".into(),
            KeyCode::Insert => "Insert".into(),
            KeyCode::Backspace => "Backspace".into(),
            KeyCode::Delete => "Delete".into(),
            KeyCode::Tab => "Tab".into(),
            KeyCode::Esc => "Esc".into(),
            KeyCode::Enter => "Enter".into(),
            _ => return String::new(),
        };
        parts.push(&key);
        parts.join("+")
    }

    /// Returns true if `ev` can be safely bound as a global shortcut without breaking typing.
    pub fn is_bindable_shortcut(ev: KeyEvent) -> bool {
        let has_mod = ev.modifiers.contains(KeyModifiers::CONTROL)
            || ev.modifiers.contains(KeyModifiers::ALT);
        match ev.code {
            KeyCode::F(1..=12) => true,
            KeyCode::BackTab => true,
            KeyCode::Enter if has_mod || ev.modifiers.contains(KeyModifiers::SHIFT) => true,
            KeyCode::Esc => false,
            KeyCode::Char(c) if has_mod && !c.is_control() => true,
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::Insert
            | KeyCode::Tab
            | KeyCode::Enter
            | KeyCode::Backspace
            | KeyCode::Delete
                if has_mod =>
            {
                true
            }
            _ => false,
        }
    }

    pub fn match_action(
        &self,
        ev: KeyEvent,
        shortcuts: &BTreeMap<String, String>,
        commands: &[PluginCommand],
    ) -> Option<Action> {
        let combo = Self::format_key(ev);
        if combo.is_empty() {
            return None;
        }

        // 1. Live settings.json shortcut overrides (highest priority, covers builtins & any /command).
        for (target_id, bound) in shortcuts {
            if !bound.is_empty() && bound.eq_ignore_ascii_case(&combo) {
                if let Some(action) = action_from_target_id(target_id) {
                    return Some(action);
                }
            }
        }

        // 2. Legacy keybindings.json overrides if not superseded in settings.shortcuts.
        if let Some(action_name) = self.legacy_overrides.get(&combo) {
            if let Some(canon) = canonical_legacy_action_id(action_name) {
                if !shortcuts.contains_key(canon) {
                    return action_from_target_id(canon);
                }
            } else if action_name.starts_with('/') && !shortcuts.contains_key(action_name) {
                return action_from_target_id(action_name);
            }
        }

        // 3. Defaults (skipped if the user rebound or explicitly unbound that target).
        let default = default_targets(commands)
            .filter(|target| !shortcuts.contains_key(*target))
            .find(|target| has_combo(&default_combos(target, commands), &combo));
        if let Some(target) = default {
            return action_from_target_id(target);
        }

        if ev.code == KeyCode::Esc && ev.modifiers.is_empty() {
            return Some(Action::InterruptOrClose);
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_h_opens_help_and_alt_a_opens_harness() {
        let kb = Keybindings::empty();
        let shortcuts = BTreeMap::new();
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
                &shortcuts,
                &[]
            ),
            Some(Action::OpenHelp)
        );
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT),
                &shortcuts,
                &[]
            ),
            Some(Action::OpenHarness)
        );
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::Char('h'), KeyModifiers::ALT),
                &shortcuts,
                &[]
            ),
            None
        );
    }

    #[test]
    fn alt_page_up_and_page_down_navigate_prompts() {
        let kb = Keybindings::empty();
        let shortcuts = BTreeMap::new();
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::PageUp, KeyModifiers::ALT),
                &shortcuts,
                &[]
            ),
            Some(Action::PrevPrompt)
        );
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::PageDown, KeyModifiers::ALT),
                &shortcuts,
                &[]
            ),
            Some(Action::NextPrompt)
        );
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::Up, KeyModifiers::ALT),
                &shortcuts,
                &[]
            ),
            Some(Action::PrevPrompt)
        );
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::Down, KeyModifiers::ALT),
                &shortcuts,
                &[]
            ),
            Some(Action::NextPrompt)
        );
        // Plain PageUp / PageDown remain free for timeline scrolling.
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
                &shortcuts,
                &[]
            ),
            None
        );
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
                &shortcuts,
                &[]
            ),
            None
        );
        assert_eq!(
            Keybindings::format_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::ALT)),
            "Alt+PageUp"
        );
        assert_eq!(
            Keybindings::format_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::ALT)),
            "Alt+PageDown"
        );
    }

    #[test]
    fn custom_shortcut_rebinds_builtin_and_binds_arbitrary_slash_commands() {
        let kb = Keybindings::empty();
        let mut shortcuts = BTreeMap::new();

        // Bind /compact to Alt+A (which was harness's default) -> clears harness conflict!
        let displaced = set_shortcut_with_conflict_clear("/compact", "Alt+A", &mut shortcuts, &[]);
        assert_eq!(displaced.as_deref(), Some("harness"));
        assert_eq!(
            resolve_shortcut_for_target("harness", &shortcuts, &[]),
            None
        );
        assert_eq!(
            resolve_shortcut_for_target("/compact", &shortcuts, &[]).as_deref(),
            Some("Alt+A")
        );
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT),
                &shortcuts,
                &[]
            ),
            Some(Action::SlashCommand("/compact".into()))
        );

        // Bind harness to F2 -> works immediately, and Alt+A still runs /compact.
        let displaced2 = set_shortcut_with_conflict_clear("harness", "F2", &mut shortcuts, &[]);
        assert_eq!(displaced2, None);
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE),
                &shortcuts,
                &[]
            ),
            Some(Action::OpenHarness)
        );

        // Bind a custom provider slash command /review to Ctrl+R.
        set_shortcut_with_conflict_clear("/review", "Ctrl+R", &mut shortcuts, &[]);
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
                &shortcuts,
                &[]
            ),
            Some(Action::SlashCommand("/review".into()))
        );

        // Reset harness restores Alt+A and unbinds conflicting /compact.
        reset_shortcut("harness", &mut shortcuts, &[]);
        assert_eq!(
            resolve_shortcut_for_target("harness", &shortcuts, &[]).as_deref(),
            Some("Alt+A")
        );
        assert_eq!(
            resolve_shortcut_for_target("/compact", &shortcuts, &[]),
            None
        );
        assert_eq!(
            kb.match_action(
                KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT),
                &shortcuts,
                &[]
            ),
            Some(Action::OpenHarness)
        );
    }

    #[test]
    fn bindable_shortcut_rejects_plain_typing_and_accepts_modifiers_and_fkeys() {
        assert!(!Keybindings::is_bindable_shortcut(KeyEvent::new(
            KeyCode::Char('a'),
            KeyModifiers::NONE
        )));
        assert!(!Keybindings::is_bindable_shortcut(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )));
        assert!(!Keybindings::is_bindable_shortcut(KeyEvent::new(
            KeyCode::Esc,
            KeyModifiers::NONE
        )));
        assert!(Keybindings::is_bindable_shortcut(KeyEvent::new(
            KeyCode::Char('k'),
            KeyModifiers::ALT
        )));
        assert!(Keybindings::is_bindable_shortcut(KeyEvent::new(
            KeyCode::Char('p'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )));
        assert!(Keybindings::is_bindable_shortcut(KeyEvent::new(
            KeyCode::F(5),
            KeyModifiers::NONE
        )));
        assert!(Keybindings::is_bindable_shortcut(KeyEvent::new(
            KeyCode::BackTab,
            KeyModifiers::SHIFT
        )));
    }

    #[test]
    fn commands_of_plugins_have_default_keys_that_can_be_changed() {
        let kb = Keybindings::empty();
        let commands = [PluginCommand {
            plugin: "usage".into(),
            name: "/usage".into(),
            shortcut: "Ctrl+U".into(),
            ..Default::default()
        }];
        let mut shortcuts = BTreeMap::new();
        let press = |c, shortcuts: &BTreeMap<String, String>| {
            let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
            kb.match_action(key, shortcuts, &commands)
        };
        let usage = Some(Action::SlashCommand("/usage".into()));
        assert_eq!(press('u', &shortcuts), usage);

        let displaced =
            set_shortcut_with_conflict_clear("find", "Ctrl+U", &mut shortcuts, &commands);
        assert_eq!(displaced.as_deref(), Some("/usage"));
        assert_eq!(press('u', &shortcuts), Some(Action::OpenFind));
        set_shortcut_with_conflict_clear("/usage", "Ctrl+Y", &mut shortcuts, &commands);
        assert_eq!(press('y', &shortcuts), usage);

        reset_shortcut("/usage", &mut shortcuts, &commands);
        assert_eq!(press('u', &shortcuts), usage);
        assert_eq!(
            resolve_shortcut_for_target("find", &shortcuts, &commands),
            None
        );
    }

    #[test]
    fn ctrl_shift_c_and_v_match_copy_and_paste() {
        let kb = Keybindings::empty();
        let shortcuts = BTreeMap::new();
        let ctrl_shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        for ch in ['c', 'C'] {
            assert_eq!(
                kb.match_action(
                    KeyEvent::new(KeyCode::Char(ch), ctrl_shift),
                    &shortcuts,
                    &[]
                ),
                Some(Action::CopyOrCancel)
            );
        }
        for ch in ['v', 'V'] {
            assert_eq!(
                kb.match_action(
                    KeyEvent::new(KeyCode::Char(ch), ctrl_shift),
                    &shortcuts,
                    &[]
                ),
                Some(Action::PasteImage)
            );
        }
    }
}
