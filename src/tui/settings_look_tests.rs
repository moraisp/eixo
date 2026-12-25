//! The tabs Bar, Colors and Plugins of the settings, driven by keys and clicks.

use super::flow_tests::Pane;
use super::*;
use crate::state::bar::{default_bar, BarEntry};
use crate::state::plugins::PluginInfo;
use crate::state::settings::Settings;
use crate::ui::overlays::{bar_suggestions, typed_item};

const WIDE: (u16, u16) = (160, 50);
const NARROW: (u16, u16) = (40, 24);

fn press(pane: &mut Pane, code: KeyCode) {
    pane.key(code, KeyModifiers::NONE);
}

fn bar(pane: &Pane) -> Vec<String> {
    let entries = pane.ui.app.settings.bar.iter();
    entries.map(BarEntry::to_line).collect()
}

/// A pane with a short bar and the terminal's colors, whatever the machine has.
async fn pane_on(name: &str, tab: &str) -> Pane {
    let mut pane = Pane::ready(name).await;
    pane.ui.app.settings.theme = "terminal".into();
    pane.ui.app.settings.bar = vec!["one".into(), "{folder}".into(), "three".into()];
    pane.ui.app.reload_theme();
    command(&mut pane, &format!("/settings {tab}"));
    assert_eq!(pane.ui.app.overlay, Overlay::Settings);
    pane
}

/// Runs a command from the composer.
fn command(pane: &mut Pane, text: &str) {
    pane.ui.app.close_overlay();
    pane.enter(text);
}

/// Replaces the text that is being edited.
fn write(pane: &mut Pane, text: &str) {
    pane.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    pane.type_text(text);
}

#[tokio::test]
async fn entries_of_the_bar_are_moved_edited_added_and_removed() {
    let mut pane = pane_on("look-bar", "bar").await;
    pane.key(KeyCode::Down, KeyModifiers::SHIFT);
    assert_eq!(bar(&pane), ["{folder}", "one", "three"]);
    press(&mut pane, KeyCode::Char('J'));
    press(&mut pane, KeyCode::Char('J'));
    assert_eq!(bar(&pane), ["{folder}", "three", "one"]);
    press(&mut pane, KeyCode::Char('K'));
    pane.key(KeyCode::Up, KeyModifiers::SHIFT);
    assert_eq!(bar(&pane), ["one", "{folder}", "three"]);

    // The bar at the bottom follows at once.
    press(&mut pane, KeyCode::Enter);
    write(&mut pane, "first");
    press(&mut pane, KeyCode::Enter);
    assert!(pane.ui.app.settings_editing_text.is_none());
    let screen = pane.screen(160, 50);
    let last = screen.lines().rev().find(|l| l.contains("three")).unwrap();
    assert!(last.contains("first"), "{screen}");

    press(&mut pane, KeyCode::Char('n'));
    pane.type_text("new");
    press(&mut pane, KeyCode::Enter);
    assert_eq!(bar(&pane), ["first", "new", "{folder}", "three"]);
    assert_eq!(pane.ui.app.overlay_selected, 1);
    press(&mut pane, KeyCode::Char('d'));
    press(&mut pane, KeyCode::Delete);
    assert_eq!(bar(&pane), ["first", "three"]);

    // Esc leaves the text, not the settings.
    press(&mut pane, KeyCode::Char('n'));
    pane.type_text("x");
    press(&mut pane, KeyCode::Esc);
    assert_eq!(bar(&pane), ["first", "three"]);
    assert_eq!(pane.ui.app.overlay, Overlay::Settings);
    press(&mut pane, KeyCode::Esc);
    assert_eq!(pane.ui.app.overlay, Overlay::None);
}

#[tokio::test]
async fn a_wrong_entry_is_not_saved_and_the_mistake_is_shown() {
    let mut pane = pane_on("look-wrong", "bar").await;
    // A mistake elsewhere does not get in the way.
    pane.ui.app.settings.bar[2] = "{nonsense}".into();
    for (text, problem) in [
        ("{modell}", "there is no item"),
        (r#"{"text": "x", "colour": "red"}"#, "colour"),
        ("{:purplish}x", "purplish"),
        ("", "needs some text"),
    ] {
        press(&mut pane, KeyCode::Enter);
        write(&mut pane, text);
        press(&mut pane, KeyCode::Enter);
        for (w, h) in [WIDE, NARROW] {
            let screen = pane.screen(w, h);
            assert!(screen.contains(problem), "{problem}\n{screen}");
        }
        assert_eq!(bar(&pane)[0], "one");
        // The text is still there to be corrected.
        assert!(pane.ui.app.settings_editing_text.is_some());
        press(&mut pane, KeyCode::Esc);
    }
    press(&mut pane, KeyCode::Enter);
    write(&mut pane, "{model}");
    press(&mut pane, KeyCode::Enter);
    assert_eq!(bar(&pane)[0], "{model}");
}

#[tokio::test]
async fn items_are_offered_and_completed_at_the_cursor() {
    let mut pane = pane_on("look-items", "bar").await;
    press(&mut pane, KeyCode::Enter);
    for (w, h) in [WIDE, NARROW] {
        assert!(pane.screen(w, h).contains("{harness"), "all items show");
    }
    write(&mut pane, "a {bran");
    let names: Vec<String> = bar_suggestions(&pane.ui.app)
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names, ["branch"]);
    press(&mut pane, KeyCode::Tab);
    pane.type_text(" {key.");
    assert!(bar_suggestions(&pane.ui.app)
        .iter()
        .any(|s| s.name == "key./plugins"));
    pane.type_text("mode");
    press(&mut pane, KeyCode::Tab);
    // Back into the first item, which is closed already.
    press(&mut pane, KeyCode::Home);
    for _ in 0.."a {bran".len() {
        press(&mut pane, KeyCode::Right);
    }
    press(&mut pane, KeyCode::Tab);
    assert_eq!(
        pane.ui.app.settings_editing_text.as_ref().unwrap().1,
        "a {branch} {key.mode}"
    );
    press(&mut pane, KeyCode::Delete);
    assert!(pane.ui.app.settings_editing_text.is_some());

    // A click on an item puts it in as well, and pasted text goes to the cursor.
    write(&mut pane, "{turn");
    pane.click("{turns}", 160, 50);
    pane.ui.on_paste(" é\n".into());
    press(&mut pane, KeyCode::Left);
    press(&mut pane, KeyCode::Backspace);
    press(&mut pane, KeyCode::Enter);
    assert_eq!(bar(&pane)[0], "{turns}");

    assert_eq!(typed_item("{{mod"), None);
    assert_eq!(typed_item("{{{mod"), Some("mod"));
    assert_eq!(typed_item(r#"{"text": ""#), None);
    assert_eq!(typed_item(r#"{"text": "{mo"#), Some("mo"));
    assert_eq!(typed_item("{model} "), None);
}

#[tokio::test]
async fn the_mode_moves_between_the_corner_and_the_bar() {
    let mut pane = pane_on("look-corner", "bar").await;
    for _ in 0..3 {
        press(&mut pane, KeyCode::Down);
    }
    press(&mut pane, KeyCode::Char('m'));
    assert_eq!(bar(&pane), ["one", "{folder}", "three", "{mode}"]);
    assert_eq!(pane.ui.app.settings.composer_corner, BarEntry::default());
    // Back into the empty corner, then in exchange for another entry.
    press(&mut pane, KeyCode::Char('m'));
    assert_eq!(bar(&pane), ["one", "{folder}", "three"]);
    press(&mut pane, KeyCode::Up);
    pane.ui.app.overlay_selected = 0;
    press(&mut pane, KeyCode::Char('m'));
    assert_eq!(bar(&pane), ["{mode}", "{folder}", "three"]);
    assert_eq!(pane.ui.app.settings.composer_corner.to_line(), "one");

    // One press only asks, and any other key takes it back.
    press(&mut pane, KeyCode::Char('r'));
    assert!(pane.screen(40, 24).contains("Press r again"));
    press(&mut pane, KeyCode::Down);
    press(&mut pane, KeyCode::Char('r'));
    assert_eq!(bar(&pane).len(), 3);
    press(&mut pane, KeyCode::Char('r'));
    assert_eq!(pane.ui.app.settings.bar, default_bar());
    assert_eq!(pane.ui.app.settings.composer_corner.to_line(), "{mode}");
}

#[tokio::test]
async fn separators_and_the_narrow_width_are_changed() {
    let mut pane = pane_on("look-separator", "bar").await;
    let row = |pane: &mut Pane, at| pane.ui.app.overlay_selected = at;
    row(&mut pane, 4);
    press(&mut pane, KeyCode::Enter);
    write(&mut pane, " / ");
    press(&mut pane, KeyCode::Enter);
    assert_eq!(pane.ui.app.settings.bar_separator, " / ");
    row(&mut pane, 6);
    press(&mut pane, KeyCode::Right);
    assert_eq!(pane.ui.app.settings.bar_narrow_below, 80);
    press(&mut pane, KeyCode::Enter);
    write(&mut pane, "4000");
    press(&mut pane, KeyCode::Enter);
    assert!(pane.screen(40, 24).contains("<0..400>"));
    write(&mut pane, "100");
    press(&mut pane, KeyCode::Enter);
    assert_eq!(pane.ui.app.settings.bar_narrow_below, 100);
    press(&mut pane, KeyCode::Char('d'));
    assert_eq!(pane.ui.app.settings.bar_narrow_below, 78);
}

#[tokio::test]
async fn a_color_applies_at_once_and_a_wrong_one_does_not() {
    use ratatui::style::Color;
    let mut pane = pane_on("look-colors", "colors").await;
    pane.type_text("accent");
    press(&mut pane, KeyCode::Down);
    press(&mut pane, KeyCode::Up);
    press(&mut pane, KeyCode::Enter);
    write(&mut pane, "reddish");
    press(&mut pane, KeyCode::Enter);
    assert!(pane.screen(40, 24).contains("reddish is no color"));
    assert!(pane.ui.app.settings.colors.is_empty());
    write(&mut pane, "#f80");
    press(&mut pane, KeyCode::Enter);
    let orange = Color::Rgb(0xff, 0x88, 0);
    assert_eq!(pane.ui.app.theme.accent, orange);
    let backend = pane.screen(160, 50);
    assert!(backend.contains("#f80*"), "{backend}");
    press(&mut pane, KeyCode::Delete);
    assert!(pane.ui.app.settings.colors.is_empty());
    assert_eq!(pane.ui.app.theme.accent, Color::Blue);
}

#[tokio::test]
async fn the_theme_steps_through_those_that_can_be_read() {
    let dir = crate::ui::theme::themes_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("zz-look-good.json");
    let broken = dir.join("zz-look-broken.json");
    std::fs::write(
        &good,
        r##"{"base": "terminal", "colors": {"red": "#010203"}}"##,
    )
    .unwrap();
    std::fs::write(&broken, "{").unwrap();
    let mut pane = pane_on("look-theme", "theme").await;
    let theme = |pane: &Pane| pane.ui.app.settings.theme.clone();
    command(&mut pane, "/settings theme zz-look-broken");
    assert!(pane.toast().contains("zz-look-broken"), "{}", pane.toast());
    command(&mut pane, "/settings theme zz-look-missing");
    assert!(pane.toast().contains("zz-look-missing"));
    assert_eq!(theme(&pane), "terminal");
    command(&mut pane, "/settings theme zz-look-good");
    assert_eq!(theme(&pane), "zz-look-good");
    assert_eq!(pane.ui.app.theme.red, ratatui::style::Color::Rgb(1, 2, 3));
    command(&mut pane, "/settings theme auto");
    command(&mut pane, "/settings theme");
    press(&mut pane, KeyCode::Right);
    assert_eq!(theme(&pane), "terminal");
    press(&mut pane, KeyCode::Left);
    assert_eq!(theme(&pane), "auto");
    // Backwards from the first is the last, and the broken one before it is left out.
    press(&mut pane, KeyCode::Left);
    assert_eq!(theme(&pane), "zz-look-good");
    press(&mut pane, KeyCode::Left);
    assert_ne!(theme(&pane), "zz-look-broken");
    let _ = std::fs::remove_file(good);
    let _ = std::fs::remove_file(broken);
}

#[tokio::test]
async fn a_plugin_is_turned_off_and_on() {
    let mut pane = Pane::ready("look-plugins").await;
    command(&mut pane, "/plugins");
    assert_eq!(pane.ui.app.settings_tab, SettingsTab::Plugins);
    for (w, h) in [WIDE, NARROW] {
        let screen = pane.screen(w, h);
        assert!(screen.contains("☑  usage"), "{screen}");
        assert!(screen.contains("/usage"), "{screen}");
        assert!(screen.contains("Yours go in"), "{screen}");
    }
    let options = json!({ "enabled": true, "color": "red" });
    let options = serde_json::from_value(options).unwrap();
    let settings = &mut pane.ui.app.settings;
    settings.plugins.insert("usage".into(), options);
    press(&mut pane, KeyCode::Enter);
    pane.settle().await;
    let settings = &pane.ui.app.settings;
    assert!(!settings.plugin_enabled("usage"));
    assert_eq!(settings.plugins["usage"].options["color"], "red");
    assert!(pane.ui.app.plugins.command("/usage").is_none());
    assert!(pane.screen(40, 24).contains("☐  usage"));
    pane.click("☐  usage", 40, 24);
    pane.settle().await;
    assert!(pane.ui.app.plugins.command("/usage").is_some());

    command(&mut pane, "/settings plugin usage off");
    pane.settle().await;
    assert!(pane.ui.app.plugins.command("/usage").is_none());
    command(&mut pane, "/settings plugin nothing on");
    assert_eq!(pane.toast(), "There is no plugin nothing");
    command(&mut pane, "/settings plugin usage maybe");
    assert!(pane.toast().starts_with("Usage: /settings plugin usage"));

    pane.ui.app.plugins.list.push(PluginInfo {
        name: "clock".into(),
        path: Some("/plugins/clock.lua".into()),
        enabled: true,
        error: Some("clock.lua:3: no such thing".into()),
    });
    command(&mut pane, "/plugins");
    press(&mut pane, KeyCode::Down);
    for (w, h) in [WIDE, NARROW] {
        let screen = pane.screen(w, h);
        assert!(screen.contains("✗  clock"), "{screen}");
        assert!(screen.contains("clock.lua:3"), "{screen}");
        assert!(!screen.contains("Yours go in"), "{screen}");
    }
}

#[tokio::test]
async fn settings_commands_change_the_look() {
    let mut pane = pane_on("look-commands", "bar").await;
    command(&mut pane, r#"/settings bar_separator "  /  ""#);
    command(&mut pane, "/settings bar_separator_narrow |");
    command(&mut pane, "/settings bar-narrow-below 90");
    command(&mut pane, "/settings composer_corner {mode} {turns}");
    command(&mut pane, "/settings color accent #010203");
    let settings = &pane.ui.app.settings;
    assert_eq!(settings.bar_separator, "  /  ");
    assert_eq!(settings.bar_separator_narrow, "|");
    assert_eq!(settings.bar_narrow_below, 90);
    assert_eq!(settings.composer_corner.to_line(), "{mode} {turns}");
    assert_eq!(settings.colors["accent"], "#010203");

    for (wrong, said) in [
        ("composer_corner {nothing}", "there is no item {nothing}"),
        ("color accent reddish", "reddish is no color"),
        ("color accents red", "There is no color role accents"),
        ("bar_narrow_below wide", "<0..400>"),
        ("bar sideways", "Usage: /settings bar"),
        ("bar_separator", "\u{20}/  "),
        ("no_such_thing 1", "Unknown setting 'no_such_thing'"),
    ] {
        let before = pane.ui.app.settings.clone();
        command(&mut pane, &format!("/settings {wrong}"));
        assert!(pane.toast().contains(said), "{wrong}: {}", pane.toast());
        assert_eq!(pane.ui.app.settings, before, "{wrong}");
    }

    command(&mut pane, "/settings color accent reset");
    command(&mut pane, "/settings bar reset");
    command(&mut pane, "/settings theme auto");
    let defaults = Settings {
        // As the pane sets them for the tests.
        request_card_click_guard_ms: 0,
        mode_switch_debounce_ms: 0,
        ..Default::default()
    };
    assert_eq!(pane.ui.app.settings, defaults);
}

#[test]
fn what_is_changed_and_reset_reaches_the_file() {
    let dir = std::env::temp_dir().join(format!("eixo-look-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let mut saved = Settings::default();
    let mut save = |app: &AppState| {
        app.settings.save_to(&path, &saved).unwrap();
        saved = app.settings.clone();
        Settings::load_from(&path)
    };
    app.plugins.list = vec![PluginInfo {
        name: "usage".into(),
        enabled: true,
        ..Default::default()
    }];
    for (key, value) in [
        ("composer_corner", "off"),
        ("color", "red #ff0000"),
        ("plugin", "usage off"),
        ("bar_separator", "\" \""),
    ] {
        assert!(run_look_command(key, value, &mut app));
    }
    assert_eq!(save(&app), (app.settings.clone(), None));
    for (key, value) in [
        ("color", "red reset"),
        ("plugin", "usage on"),
        ("bar", "reset"),
    ] {
        assert!(run_look_command(key, value, &mut app));
    }
    assert_eq!(app.settings, Settings::default());
    assert_eq!(save(&app), (Settings::default(), None));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn tabs_rows_and_footer_can_be_clicked_at_any_width() {
    for (name, (w, h)) in [("look-click-wide", WIDE), ("look-click-narrow", NARROW)] {
        let mut pane = pane_on(name, "general").await;
        let mut seen = Vec::new();
        for _ in SettingsTab::ALL {
            press(&mut pane, KeyCode::Tab);
            let screen = pane.screen(w, h);
            let areas = pane.ui.areas.as_ref().unwrap();
            let modal = areas.overlay_rect.unwrap();
            let hits = areas.ui_hits.iter();
            let tabs = hits.filter(|r| matches!(r.hit, UiHit::OverlaySettingsTab(_)));
            assert_eq!(tabs.count(), SettingsTab::ALL.len(), "{screen}");
            for hit in &areas.ui_hits {
                if matches!(hit.hit, UiHit::OverlayKey(..) | UiHit::OverlayItem(_)) {
                    assert!(hit.area.x > modal.x && hit.area.right() < modal.right());
                    assert!(hit.area.y > modal.y && hit.area.bottom() < modal.bottom());
                }
            }
            seen.push(pane.ui.app.settings_tab);
        }
        assert_eq!(seen.last(), Some(&SettingsTab::General));
        press(&mut pane, KeyCode::BackTab);
        assert_eq!(pane.ui.app.settings_tab, SettingsTab::Plugins);

        pane.click("Bar", w, h);
        assert_eq!(pane.ui.app.settings_tab, SettingsTab::Bar);
        pane.click("{folder}", w, h);
        assert_eq!(pane.ui.app.overlay_selected, 1);
        assert!(pane.ui.app.settings_editing_text.is_none());
        pane.click("J down", w, h);
        assert_eq!(bar(&pane), ["one", "three", "{folder}"]);
        pane.click("{folder}", w, h);
        assert!(pane.ui.app.settings_editing_text.is_some());
        pane.click("Esc cancel", w, h);
        pane.click("r reset", w, h);
        pane.click("r really reset", w, h);
        assert_eq!(pane.ui.app.settings.bar, default_bar());
        pane.click("Colors", w, h);
        pane.click("→ next", w, h);
        assert_ne!(pane.ui.app.settings.theme, "terminal");
        pane.click("Esc", w, h);
        assert_eq!(pane.ui.app.overlay, Overlay::None);
    }
}

#[tokio::test]
async fn executors_look_like_the_main_session() {
    let (mut pane, _) = super::team_tests::with_worker("look-executors").await;
    command(&mut pane, "/settings theme terminal");
    command(&mut pane, "/settings color red #010203");
    command(&mut pane, "/settings bar_separator /");
    let app = &pane.ui.app;
    let executor = &app.team.workers[0].app;
    assert_eq!(executor.theme, app.theme);
    assert_eq!(executor.settings.bar_separator, "/");
}
