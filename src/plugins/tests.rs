//! Plugins without a terminal: what they show, and what they want done.

use serde_json::json;

use super::files::find_plugins_in;
use super::*;
use crate::state::plugins::{CardRow, ItemClick, Piece, PluginCard};

fn source(name: &str, code: &str) -> Source {
    Source {
        name: name.into(),
        code: code.into(),
        ..Default::default()
    }
}

fn host(code: &str) -> PluginHost {
    host_of(&[("mine", code)])
}

fn host_of(plugins: &[(&str, &str)]) -> PluginHost {
    let mut host = PluginHost::default();
    host.world().reserved = vec!["compact"];
    let sources = plugins.iter().map(|(name, code)| source(name, code));
    host.load(sources.collect(), &Settings::default());
    host
}

fn toasts(host: &mut PluginHost) -> Vec<String> {
    let toast = |effect| match effect {
        Effect::Toast(text) => Some(text),
        _ => None,
    };
    host.take_effects().into_iter().filter_map(toast).collect()
}

fn card(host: &mut PluginHost) -> Option<PluginCard> {
    host.changed = true;
    host.board().unwrap().card
}

fn text(pieces: &[Piece]) -> String {
    pieces.iter().map(|piece| piece.text.as_str()).collect()
}

/// What a row says, without how it looks.
fn row_text(row: &CardRow) -> String {
    match row {
        CardRow::Text(pieces) => text(pieces),
        CardRow::Heading(heading) => format!("# {heading}"),
        CardRow::Divider => "---".into(),
        CardRow::Field { label, value } => format!("{}: {}", label.text, text(value)),
        CardRow::Gauge {
            label,
            percent,
            note,
            ..
        } => format!("{} {percent}% {note}", label.text)
            .trim_end()
            .into(),
    }
}

fn rows(host: &mut PluginHost) -> Vec<String> {
    card(host).unwrap().rows.iter().map(row_text).collect()
}

fn styles(pieces: &[Piece]) -> Vec<(&str, &str)> {
    let pieces = pieces.iter();
    pieces
        .map(|p| (p.text.as_str(), p.style.as_str()))
        .collect()
}

#[test]
fn a_plugin_puts_items_into_the_bar_and_takes_them_away() {
    let mut host = host(
        r#"
        eixo.bar({ "a", { "hi", "red" }, 7 }, { click = "/usage" })
        eixo.bar("part", { part = "two", click = function() eixo.bar(nil, { part = "two" }) end })
        eixo.bar("plain", { part = "three" })
        "#,
    );
    let board = host.board().unwrap();
    assert_eq!(board.list[0].error, None);
    let mine = &board.items["mine"];
    assert_eq!(styles(&mine.pieces), [("a", ""), ("hi", "red"), ("7", "")]);
    assert_eq!(mine.click, ItemClick::Target("/usage".into()));
    assert_eq!(board.items["mine.two"].click, ItemClick::Callback);
    assert_eq!(board.items["mine.three"].click, ItemClick::Nothing);
    assert!(host.board().is_none());

    host.item_clicked("mine.two");
    let board = host.board().unwrap();
    let names: Vec<_> = board.items.keys().collect();
    assert_eq!(names, ["mine", "mine.three"]);
}

#[test]
fn text_of_a_plugin_cannot_control_the_terminal() {
    let mut host = host(r#"eixo.bar("a\27[2Jb\nc")"#);
    let shown = text(&host.board().unwrap().items["mine"].pieces);
    assert!(
        !shown.contains('\u{1b}') && !shown.contains('\n'),
        "{shown:?}"
    );
}

#[test]
fn commands_run_with_what_was_typed_after_them() {
    let mut host = host(
        r#"
        eixo.command({ name = "/Hello", shortcut = "Ctrl+Y", run = function() eixo.toast("old") end })
        eixo.command({
          name = "hello", description = "Says hello", shortcut = "Ctrl+Y",
          run = function(arg) eixo.toast("hello " .. arg) end,
        })
        eixo.bar(eixo.key("/hello"))
        "#,
    );
    let board = host.board().unwrap();
    assert_eq!(board.commands.len(), 1);
    let command = board.command("/hello").unwrap();
    assert_eq!(command.description, "Says hello");
    assert_eq!(text(&board.items["mine"].pieces), "Ctrl+Y");
    assert!(host.command("/hello", "you"));
    assert!(!host.command("/other", ""));
    assert_eq!(toasts(&mut host), ["hello you"]);
}

#[test]
fn a_command_that_is_taken_is_an_error() {
    let hello = r#"eixo.command({ name = "hello", run = function() eixo.toast(eixo.name) end })"#;
    let compact = r#"eixo.command({ name = "Compact", run = print })"#;
    let spaced = r#"eixo.command({ name = "a b", run = print })"#;
    let nothing = r#"eixo.command({ name = "idle" })"#;
    let plugins = [
        ("a", hello),
        ("b", hello),
        ("c", compact),
        ("d", spaced),
        ("e", nothing),
    ];
    let mut host = host_of(&plugins);
    let board = host.board().unwrap();
    assert_eq!(board.commands.len(), 1);
    assert_eq!(board.commands[0].plugin, "a");
    let error = |at: usize| board.list[at].error.as_deref().unwrap_or("");
    assert_eq!(error(0), "");
    assert!(error(1).contains("/hello is a command of the plugin a"));
    assert!(error(2).contains("/compact is a command of eixo"));
    assert!(error(3).contains("letters, digits"));
    assert!(!error(4).is_empty());
    assert_eq!(toasts(&mut host).len(), 4);
    host.command("/hello", "");
    assert_eq!(toasts(&mut host), ["a"]);
}

#[test]
fn events_go_to_those_who_listen() {
    let mut host = host_of(&[
        (
            "one",
            r#"eixo.on("turn.completed", function(p) eixo.toast("one " .. p.status) end)"#,
        ),
        (
            "all",
            r#"eixo.on("*", function(p, name) eixo.toast("all " .. name .. " " .. tostring(p)) end)"#,
        ),
    ]);
    assert!(host.listens("anything"));
    host.event("turn.completed", &json!({ "status": "ok" }));
    let said = toasts(&mut host);
    assert_eq!(said[0], "one ok");
    assert!(said[1].starts_with("all turn.completed table"));
    host.event("session.changed", &Value::Null);
    assert_eq!(toasts(&mut host), ["all session.changed nil"]);

    let host = super::tests::host(r#"eixo.on("turn.completed", print)"#);
    assert!(host.listens("turn.completed") && !host.listens("turn.started"));
}

#[test]
fn timers_go_off_when_they_are_due() {
    let mut host = host(
        r#"
        local n = 0
        cancel = eixo.every(10, function() n = n + 1; eixo.toast("every " .. n) end)
        eixo.after(5, function() eixo.toast("after") end)
        eixo.after(30, function() cancel() end)
        "#,
    );
    let start = Instant::now();
    let at = |secs: u64| start + Duration::from_secs(secs);
    host.run_timers(at(1));
    assert!(toasts(&mut host).is_empty());
    host.run_timers(at(6));
    assert_eq!(toasts(&mut host), ["after"]);
    host.run_timers(at(11));
    assert_eq!(toasts(&mut host), ["every 1"]);
    assert_eq!(host.next_due(), Some(at(21)));
    // Slept for long: it goes off once, not once for each time it missed.
    host.run_timers(at(29));
    assert_eq!(toasts(&mut host), ["every 2"]);
    host.run_timers(at(32));
    assert!(toasts(&mut host).is_empty());
    assert_eq!(host.next_due(), None);
}

#[test]
fn a_timer_can_cancel_one_that_is_due_with_it() {
    let mut host = host(
        r#"
        local cancel
        eixo.after(1, function() cancel() end)
        cancel = eixo.after(1, function() eixo.toast("too late") end)
        "#,
    );
    host.run_timers(Instant::now() + Duration::from_secs(2));
    assert!(toasts(&mut host).is_empty());
}

#[test]
fn timers_leave_the_interface_time_for_other_things() {
    let host = host("eixo.after(0, print) eixo.every(0, print) eixo.every(0/0, print)");
    let soon = Instant::now() + Duration::from_millis(10);
    assert!(host.next_due().unwrap() > soon);
}

#[test]
fn commands_and_calls_are_answered_through_a_callback() {
    let mut host = host(
        r#"
        local function say(result, err)
          eixo.toast(err and "error " .. err or result.stdout or result.quota)
        end
        eixo.run("date", say)
        eixo.run({ "git", "status" }, { cwd = "/x", stdin = "in", timeout = 0 }, say)
        eixo.call("usage.summary", { driver = "pi" }, say)
        eixo.call("ping")
        "#,
    );
    let effects = host.take_effects();
    let [first, second, call, ping] = &effects[..] else {
        panic!("{effects:?}");
    };
    let Effect::Run { id: date, spec } = first else {
        panic!("{first:?}");
    };
    assert_eq!(spec.argv, ["sh", "-c", "date"]);
    assert_eq!(spec.timeout, Duration::from_secs(30));
    let Effect::Run { id: git, spec } = second else {
        panic!("{second:?}");
    };
    assert_eq!(spec.argv, ["git", "status"]);
    assert_eq!(spec.cwd.as_deref(), Some("/x"));
    assert_eq!(spec.stdin.as_deref(), Some("in"));
    assert_eq!(spec.timeout, Duration::from_millis(100));
    let Effect::Call { id, method, params } = call else {
        panic!("{call:?}");
    };
    assert_eq!(
        (method.as_str(), params),
        ("usage.summary", &json!({ "driver": "pi" }))
    );
    let Effect::Call { params, .. } = ping else {
        panic!("{ping:?}");
    };
    assert_eq!(*params, json!({}));

    // In any order, and each only once.
    host.reply(*id, Ok(json!({ "quota": "5h" })));
    host.reply(*git, Err("no such file".into()));
    host.reply(*date, Ok(json!({ "stdout": "today" })));
    host.reply(*date, Ok(json!({ "stdout": "again" })));
    assert_eq!(toasts(&mut host), ["5h", "error no such file", "today"]);
}

#[test]
fn an_answer_that_comes_after_a_reload_goes_nowhere() {
    let code = r#"eixo.run("date", function(r) eixo.toast(r.stdout) end)"#;
    let mut host = host(code);
    let Effect::Run { id: old, .. } = host.take_effects()[0] else {
        panic!();
    };
    host.load(vec![source("mine", code)], &Settings::default());
    let Effect::Run { id: new, .. } = host.take_effects()[0] else {
        panic!();
    };
    assert_ne!(old, new);
    host.reply(old, Ok(json!({ "stdout": "old" })));
    assert!(toasts(&mut host).is_empty());
    host.reply(new, Ok(json!({ "stdout": "new" })));
    assert_eq!(toasts(&mut host), ["new"]);
}

#[test]
fn a_command_must_be_text_or_a_list() {
    for call in ["eixo.run(nil)", "eixo.run({})", "eixo.run(true, print)"] {
        let mut host = host(call);
        assert!(toasts(&mut host)[0].contains("needs a command"), "{call}");
        assert!(host.take_effects().is_empty(), "{call}");
    }
    let mut host = host("eixo.run('date', { timeout = 0/0 })");
    assert_eq!(toasts(&mut host).len(), 1);
}

#[test]
fn a_card_from_a_table_has_all_kinds_of_rows() {
    let mut host = host(
        r#"
        eixo.open({
          title = "Things", badge = { "3", "cyan" },
          rows = {
            "plain", { { "red", "red" }, " and plain" }, "",
            { heading = "Head" }, { divider = true },
            { label = "Name", value = "x" }, { label = { "Name", "fg" } },
            { label = "5h", gauge = 140, note = "soon", color = "red" }, { gauge = 0 },
          },
        })
        "#,
    );
    assert_eq!(host.take_effects(), [Effect::OpenCard]);
    let shown = [
        "plain",
        "red and plain",
        "",
        "# Head",
        "---",
        "Name: x",
        "Name: ",
        "5h 100% soon",
        " 0%",
    ];
    assert_eq!(rows(&mut host), shown);
    let card = card(&mut host).unwrap();
    assert_eq!(
        (card.plugin.as_str(), card.title.as_str()),
        ("mine", "Things")
    );
    assert_eq!(
        (card.badge.text.as_str(), card.badge.style.as_str()),
        ("3", "cyan")
    );
    assert!(matches!(&card.rows[6], CardRow::Field { label, .. } if label.style == "fg"));
}

const COUNTER: &str = r#"
    local n, tab, all = 0, 1, false
    eixo.open(function()
      local tabs = {}
      for i, name in ipairs({ "one", "two", "three" }) do
        tabs[i] = {
          label = name, selected = not all and tab == i, active = i == 2,
          run = function() tab, all = i, false end,
        }
      end
      tabs[4] = { label = "All", right = true, selected = all, run = function() all = true end }
      return {
        title = "Count", tabs = tabs, rows = {
          "n " .. n,
          { "first", run = function() n = 10 end },
          "between",
          { "second", run = function() n = 20 end },
        },
        actions = {
          { key = "+", label = "more", run = function() n = n + 1 end },
          { key = "x", label = "close", run = eixo.close },
          { key = "n", label = "nothing" },
        },
        on_close = function() eixo.toast("closed, open: " .. tostring(eixo.is_open())) end,
      }
    end)
"#;

fn selected_tab(host: &mut PluginHost) -> String {
    let card = card(host).unwrap();
    let mut selected = card.tabs.iter().filter(|tab| tab.selected);
    let tab = selected.next().unwrap().label.clone();
    assert!(selected.next().is_none());
    tab
}

#[test]
fn a_card_from_a_function_is_made_anew_after_each_step() {
    let mut host = host(COUNTER);
    assert_eq!(rows(&mut host)[0], "n 0");
    host.card_input(CardInput::Action(0));
    host.card_input(CardInput::Action(0));
    host.card_input(CardInput::Action(2));
    host.card_input(CardInput::Action(9));
    assert_eq!(rows(&mut host)[0], "n 2");
    assert_eq!(card(&mut host).unwrap().picks, [1, 3]);
    host.card_input(CardInput::Pick(1));
    assert_eq!(rows(&mut host)[0], "n 20");
    host.card_input(CardInput::Pick(2));
    assert_eq!(rows(&mut host)[0], "n 20");
    host.take_effects();

    host.card_input(CardInput::Close);
    assert_eq!(card(&mut host), None);
    assert_eq!(toasts(&mut host), ["closed, open: false"]);
    host.card_input(CardInput::Action(0));
    host.card_input(CardInput::Close);
    assert!(host.take_effects().is_empty());
}

#[test]
fn a_plugin_can_close_its_own_card() {
    let mut host = host(COUNTER);
    host.take_effects();
    host.card_input(CardInput::Action(1));
    assert_eq!(card(&mut host), None);
    assert_eq!(host.take_effects(), [Effect::CloseCard]);
}

#[test]
fn steps_go_round_the_tabs_and_pass_by_those_at_the_right_end() {
    let mut host = host(COUNTER);
    let mut step = |input| {
        host.card_input(input);
        selected_tab(&mut host)
    };
    assert_eq!(step(CardInput::StepTab(1)), "two");
    assert_eq!(step(CardInput::StepTab(1)), "three");
    assert_eq!(step(CardInput::StepTab(1)), "one");
    assert_eq!(step(CardInput::StepTab(-1)), "three");
    assert_eq!(step(CardInput::Tab(1)), "two");
    // From there it goes on where it was.
    assert_eq!(step(CardInput::Tab(3)), "All");
    assert_eq!(step(CardInput::StepTab(1)), "three");
    assert_eq!(step(CardInput::Tab(3)), "All");
    assert_eq!(step(CardInput::StepTab(-1)), "two");
}

#[test]
fn a_step_without_tabs_does_nothing() {
    let only_right = r#"{ tabs = { { label = "All", right = true, run = eixo.close } } }"#;
    for view in [
        "{}",
        "{ tabs = {} }",
        "{ tabs = { { label = 'x' } } }",
        only_right,
    ] {
        let mut host = host(&format!("eixo.open({view})"));
        host.card_input(CardInput::StepTab(1));
        host.card_input(CardInput::StepTab(-1));
        assert!(card(&mut host).is_some(), "{view}");
        assert_eq!(host.board().map(|b| b.list[0].error.clone()), None);
    }
}

#[test]
fn there_is_one_card_at_a_time() {
    let open = r#"
        eixo.command({ name = eixo.name, run = function()
          eixo.open({
            title = eixo.name,
            on_close = function()
              eixo.toast(eixo.name .. " closed")
              eixo.open({ title = "again" })
            end,
          })
        end })
        eixo.command({ name = eixo.name .. "-open", run = function()
          eixo.toast(tostring(eixo.is_open()))
        end })
    "#;
    let mut host = host_of(&[("a", open), ("b", open)]);
    let title = |host: &mut PluginHost| card(host).unwrap().title;
    host.command("/a", "");
    assert_eq!(title(&mut host), "a");
    host.take_effects();
    // Two that open a card whenever theirs is closed do not go on for ever.
    host.command("/b", "");
    assert_eq!(title(&mut host), "b");
    let effects = host.take_effects();
    let closed = Effect::Toast("a closed".into());
    assert_eq!(effects, [closed, Effect::OpenCard]);
    host.command("/a-open", "");
    host.command("/b-open", "");
    assert_eq!(toasts(&mut host), ["false", "true"]);
}

#[test]
fn a_card_that_cannot_be_made_is_closed() {
    let mut host = host(
        r#"
        local broken = false
        eixo.on("break", function() broken = true end)
        eixo.on("open", function() eixo.open(7) end)
        eixo.open(function()
          if broken then return { rows = "no list" } end
          return { title = "fine" }
        end)
        "#,
    );
    host.take_effects();
    host.event("open", &Value::Null);
    assert!(toasts(&mut host)[0].contains("needs a table"));
    assert!(card(&mut host).is_some());
    host.event("break", &Value::Null);
    assert_eq!(card(&mut host), None);
    let effects = host.take_effects();
    assert_eq!(effects[0], Effect::CloseCard);
    assert!(matches!(&effects[1], Effect::Toast(text) if text.contains("`rows` must be a list")));

    // One that never showed takes nothing from the screen.
    let mut host = super::tests::host("eixo.open(function() return 1 end)");
    let effects = host.take_effects();
    assert!(matches!(
        effects[..],
        [Effect::Toast(_), Effect::Log { .. }]
    ));
}

#[test]
fn a_card_that_was_opened_before_an_error_is_there() {
    let mut host = host(r#"eixo.open({ title = "here" }) error("oh")"#);
    assert_eq!(card(&mut host).unwrap().title, "here");
    assert!(toasts(&mut host)[0].ends_with("oh"));
}

#[test]
fn a_plugin_that_never_ends_is_stopped_and_the_others_go_on() {
    let endless = [
        "while true do end",
        "while true do pcall(function() while true do end end) end",
        "while true do xpcall(function() while true do end end, function() end) end",
        "local function f() while true do pcall(f) end end f()",
        "while true do coroutine.wrap(function() while true do end end)() end",
        "eixo.open(function() while true do end end)",
    ];
    for code in endless {
        let started = Instant::now();
        let fine = r#"eixo.on("x", function() eixo.toast("fine") end)"#;
        let mut host = host_of(&[("bad", code), ("good", fine)]);
        assert!(started.elapsed() < Duration::from_secs(3), "{code}");
        let board = host.board().unwrap();
        let error = board.list[0].error.as_deref().unwrap_or("");
        assert!(error.contains("took longer than 400 ms"), "{code}: {error}");
        assert_eq!(board.list[1].error, None);
        host.take_effects();
        host.event("x", &Value::Null);
        assert_eq!(toasts(&mut host), ["fine"]);
    }
}

#[test]
fn errors_can_still_be_caught() {
    let mut host = host(
        r#"
        local ok, err = pcall(error, "oh", 0)
        local seen = select(2, xpcall(error, function(e) return "seen " .. e end, "no", 0))
        local a, b, c = pcall(function(...) return ... end, 1, nil)
        eixo.toast(tostring(ok) .. " " .. err .. ", " .. seen .. ", " .. tostring(a) .. b .. tostring(c))
        "#,
    );
    assert_eq!(toasts(&mut host), ["false oh, seen no, true1nil"]);
}

#[test]
fn an_error_is_said_once() {
    let mut host = host(r#"eixo.every(1, function() error("oh no") end)"#);
    let mut now = Instant::now();
    let mut said = Vec::new();
    for _ in 0..5 {
        now += Duration::from_secs(2);
        host.run_timers(now);
        said.extend(host.take_effects());
    }
    let [Effect::Toast(toast), Effect::Log { plugin, text }] = &said[..] else {
        panic!("{said:?}");
    };
    assert_eq!(toast, "Plugin mine: mine.lua:1: oh no");
    assert_eq!(
        (plugin.as_str(), text.as_str()),
        ("mine", "mine.lua:1: oh no")
    );
    let board = host.board().unwrap();
    assert_eq!(board.list[0].error.as_deref(), Some("mine.lua:1: oh no"));
}

#[test]
fn a_plugin_that_does_not_start_says_why() {
    let mut host = host("this is not Lua");
    let why = "Plugin mine: mine.lua:1: syntax error near 'is'";
    assert_eq!(toasts(&mut host), [why]);
    let unreadable = Source {
        error: Some("permission denied".into()),
        ..source("mine", "")
    };
    host.load(vec![unreadable], &Settings::default());
    assert_eq!(toasts(&mut host), ["Plugin mine: permission denied"]);
    let list = host.board().unwrap().list;
    assert_eq!(list[0].error.as_deref(), Some("permission denied"));
}

#[test]
fn a_plugin_that_wants_things_without_end_is_held_back() {
    let mut host = host(
        r#"
        eixo.command({ name = "again", run = function() eixo.slash("/again") end })
        eixo.command({ name = "log", run = function() while true do print("x") end end })
        "#,
    );
    let mut runs = 0;
    host.command("/again", "");
    while host
        .take_effects()
        .contains(&Effect::Slash("/again".into()))
    {
        runs += 1;
        assert!(runs < 1000);
        host.command("/again", "");
    }
    assert!(runs >= 10);
    let error = host.board().unwrap().list[0].error.clone().unwrap();
    assert!(error.contains("too much at once"));
    host.command("/log", "");
    assert!(host.take_effects().len() < 2000);
}

#[test]
fn what_is_left_out_takes_no_memory() {
    let mut host = host(
        r#"
        local big = ("x"):rep(10000000)
        eixo.command({ name = "log", run = function() while true do print(big) end end })
        eixo.command({ name = "run", run = function()
          while true do eixo.run("true", function() end) end
        end })
        "#,
    );
    host.command("/log", "");
    let bytes = |effect: &Effect| match effect {
        Effect::Log { text, .. } => text.len(),
        _ => 0,
    };
    let kept: usize = host.take_effects().iter().map(bytes).sum();
    assert!(kept < 100_000_000, "{kept}");
    host.command("/run", "");
    let registry = host.plugins[0].registry.clone();
    assert!(registry.borrow().effects.len() < 2000);
    host.take_effects();
    assert!(registry.borrow().replies.len() <= MAX_EFFECTS);
}

#[test]
fn a_plugin_that_is_always_too_slow_does_not_keep_the_interface() {
    let mut host = host(
        r#"
        eixo.every(0.25, function() while true do end end)
        eixo.command({ name = "hi", run = function() eixo.toast("hi") end })
        "#,
    );
    let mut runs = 0;
    while let Some(due) = host.next_due() {
        host.run_timers(due);
        runs += 1;
        assert!(runs <= STUCK_AFTER);
    }
    let error = host.board().unwrap().list[0].error.clone().unwrap();
    assert!(error.contains("timers and events are off"), "{error}");
    host.take_effects();
    host.command("/hi", "");
    assert_eq!(toasts(&mut host), ["hi"]);
}

#[test]
fn a_card_that_starts_a_timer_each_time_does_not_do_so_for_ever() {
    for start in ["eixo.every(1, function() end)", "eixo.on('x', print)"] {
        let code = format!("eixo.open(function() {start} return {{ title = 'x' }} end)");
        let mut host = host(&code);
        for _ in 0..2 * MAX_REGISTERED {
            host.draw_card();
        }
        let registry = host.plugins[0].registry.borrow();
        assert!(registry.timers.len() + registry.handlers.len() <= MAX_REGISTERED);
        drop(registry);
        assert!(toasts(&mut host)[0].contains("has 200"), "{start}");
    }
}

#[test]
fn a_character_that_is_cut_in_two_is_no_error() {
    let mut host = host(r#"eixo.bar(("é"):sub(1, 1) .. "x") print(("é"):sub(1, 1))"#);
    let board = host.board().unwrap();
    assert_eq!(board.list[0].error, None);
    assert_eq!(text(&board.items["mine"].pieces), "\u{fffd}x");
}

#[test]
fn print_goes_to_the_log() {
    let mut host = host(r#"print("a", 1, nil, true)"#);
    let line = Effect::Log {
        plugin: "mine".into(),
        text: "a\t1\tnil\ttrue".into(),
    };
    assert_eq!(host.take_effects(), [line]);
}

#[test]
fn what_would_freeze_or_end_the_interface_is_gone() {
    let mut host = host(
        r#"
        for _, name in ipairs({ "os.execute", "os.exit", "io.popen", "io.read", "io.write",
            "io.input", "io.output", "io.stdin", "io.stdout", "io.stderr", "io.close" }) do
          local lib, field = name:match("(%w+)%.(%w+)")
          if _G[lib][field] ~= nil then eixo.toast(name) end
        end
        if debug then eixo.toast("debug") end
        for name, read in pairs({ lines = io.lines, dofile = dofile, loadfile = loadfile }) do
          if pcall(read) then eixo.toast(name) end
        end
        "#,
    );
    assert!(toasts(&mut host).is_empty());
    assert_eq!(host.board().unwrap().list[0].error, None);
}

#[test]
fn null_is_nil() {
    let mut host = host(
        r#"
        local got = eixo.json.decode('{"a": null, "b": [1, 2], "c": {}}')
        eixo.toast(tostring(got.a) .. #got.b .. eixo.json.encode(got.b) .. eixo.json.encode(got.c))
        eixo.on("x", function(p)
          eixo.toast(tostring(p.windows) .. tostring(eixo.session().model) .. tostring(eixo.options.x))
        end)
        eixo.call("x", nil, function(result, err) eixo.toast(tostring(result) .. tostring(err)) end)
        "#,
    );
    host.world().session = json!({ "model": null });
    let effects = host.take_effects();
    let said = |at: usize| match &effects[at] {
        Effect::Toast(text) => text.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(said(0), "nil2[1,2]{}");
    let Effect::Call { id, .. } = effects[1] else {
        panic!("{effects:?}");
    };
    host.reply(id, Ok(Value::Null));
    host.event("x", &json!({ "windows": null }));
    assert_eq!(toasts(&mut host), ["nilnil", "nilnilnil"]);
}

#[test]
fn options_reach_the_plugin_and_one_that_is_off_does_not_run() {
    let written = json!({ "plugins": {
        "on": { "city": "Porto", "limits": [1, 2] },
        "off": { "enabled": false },
    }});
    let settings: Settings = serde_json::from_value(written).unwrap();
    let say =
        "eixo.toast(eixo.name .. tostring(eixo.options.city) .. #(eixo.options.limits or {}))";
    let mut host = PluginHost::default();
    let sources = ["on", "off", "bare"].map(|name| source(name, say));
    host.load(sources.into(), &settings);
    assert_eq!(toasts(&mut host), ["onPorto2", "barenil0"]);
    let board = host.board().unwrap();
    let enabled: Vec<bool> = board.list.iter().map(|p| p.enabled).collect();
    assert_eq!(enabled, [true, false, true]);
    assert!(board.owns_item("off.part") && !board.owns_item("other"));
}

/// A plugins folder that is gone after the test.
struct Folder(std::path::PathBuf);

impl Folder {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("eixo-plugins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, code) in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, code).unwrap();
        }
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn plugins_of_the_user_are_found_and_replace_ours() {
    let folder = Folder::new(
        "find",
        &[
            ("usage.lua", "eixo.toast('my usage')"),
            (
                "deep/init.lua",
                "eixo.toast(require('part.name') .. ' ' .. eixo.dir:match('[^/]+$'))",
            ),
            ("deep/part/name.lua", "return 'from a file'"),
            (
                "flat.lua",
                "eixo.toast(tostring(pcall(require, 'usage')) .. package.path)",
            ),
            ("bad name.lua", ""),
            ("notes.txt", "no plugin"),
            (".hidden.lua", "error()"),
            ("library/other.lua", "error()"),
        ],
    );
    let found = find_plugins_in(&folder.0);
    let names: Vec<_> = found.iter().map(|source| source.name.as_str()).collect();
    assert_eq!(names, ["bad name", "deep", "flat", "usage"]);
    assert_eq!(found[3].path, Some(folder.0.join("usage.lua")));
    let mut host = PluginHost::default();
    host.load(found, &Settings::default());
    let said = toasts(&mut host);
    assert!(said.contains(&"from a file deep".into()), "{said:?}");
    assert!(said.contains(&"false".into()), "{said:?}");
    assert!(said.contains(&"my usage".into()), "{said:?}");
    assert!(said.iter().any(|t| t.contains("letters, digits")));
    assert_eq!(said.len(), 4);

    let ours = find_plugins_in(&folder.0.join("nowhere"));
    assert_eq!(ours.len(), BUILT_IN.len());
    assert_eq!(ours[0].path, None);
}

// ---- The usage plugin ----

/// The built-in plugin with a session on `driver`, and harnesses that are set up.
struct Usage {
    host: PluginHost,
}

impl Usage {
    fn new(driver: &str, others: &[&str]) -> Self {
        Self::with_options(driver, others, json!({}))
    }

    fn with_options(driver: &str, others: &[&str], options: Value) -> Self {
        let mut host = PluginHost::default();
        host.world().session = session_on(driver);
        let known = ["antigravity", "claudeAgent", "codex", "cursor", "pi"];
        let harnesses = known.map(|id| {
            let mut harness = about_harness(id);
            harness["configured"] = (id == driver || others.contains(&id) || id == "pi").into();
            harness["usage"] = (id != "pi").into();
            harness
        });
        host.world().harnesses = harnesses.to_vec().into();
        let written = json!({ "plugins": { "usage": options } });
        let settings = serde_json::from_value(written).unwrap();
        let ours = built_in_source("usage").unwrap();
        host.load(vec![source("usage", ours)], &settings);
        Self { host }
    }

    /// What the bridge is asked, as id, harness and whether it must be fresh.
    fn calls(&mut self) -> Vec<(u64, String, bool)> {
        let effects = self.host.take_effects();
        let session = self.host.world().session["driver"].clone();
        let call = |effect| match effect {
            Effect::Call { id, method, params } => {
                assert_eq!(method, "usage.summary");
                assert_eq!(params["cwd"], "/work");
                let ours = params["driver"] == session;
                assert_eq!(
                    params["sessionId"],
                    if ours { json!("s1") } else { Value::Null }
                );
                let driver = params["driver"].as_str().unwrap().to_string();
                Some((id, driver, params["fresh"] == true))
            }
            Effect::Toast(text) => panic!("{text}"),
            _ => None,
        };
        effects.into_iter().filter_map(call).collect()
    }

    /// Answers all that the bridge is asked, and says for which harnesses that was.
    fn answer(&mut self, answer: impl Fn(&str) -> Result<Value, String>) -> Vec<(String, bool)> {
        let mut asked = Vec::new();
        for (id, driver, fresh) in self.calls() {
            self.host.reply(id, answer(&driver));
            asked.push((driver, fresh));
        }
        asked
    }

    /// Opens the card of a session whose harness says `usage`.
    fn open(&mut self, usage: Value) {
        self.answer(|_| Ok(usage.clone()));
        self.host.command("/usage", "");
        self.answer(|_| Ok(usage.clone()));
    }

    fn press(&mut self, key: &str) {
        let card = card(&mut self.host).unwrap();
        let at = card.actions.iter().position(|action| action.key == key);
        self.host.card_input(CardInput::Action(at.unwrap()));
    }

    fn rows(&mut self) -> Vec<String> {
        rows(&mut self.host)
    }

    fn bar(&mut self) -> Option<Vec<Piece>> {
        self.host.changed = true;
        let board = self.host.board().unwrap();
        assert_eq!(board.list[0].error, None);
        board.items.get("usage").map(|item| {
            assert_eq!(item.click, ItemClick::Target("/usage".into()));
            item.pieces.clone()
        })
    }

    fn pill(&mut self, pill: &str) -> Vec<Piece> {
        self.host
            .event("usage.updated", &json!({ "quotaPill": pill }));
        self.bar().unwrap()
    }
}

fn session_on(driver: &str) -> Value {
    json!({
        "id": "s1", "driver": driver, "harness": about_harness(driver)["name"],
        "display_name": "Mine", "model": "big-model", "cwd": "/work",
        "tokens": { "turns": 0, "priced_turns": 0, "cost": 0.0, "saved": 0.0, "fast_premium": 0.0 },
        "team": { "executors": 0 },
    })
}

fn quota(percent: f64) -> Value {
    json!({ "windows": [{ "label": "5h", "usedPercent": percent }] })
}

#[test]
fn the_quota_stands_in_the_bar() {
    let mut usage = Usage::new("claudeAgent", &[]);
    assert_eq!(usage.calls().len(), 1);
    assert_eq!(usage.bar(), None);
    let bar = usage.pill("5h 19% · wk 36%");
    let shown = [
        ("5h ", "muted"),
        ("19%", "cyan underline"),
        (" · ", "muted"),
        ("week ", "muted"),
        ("36%", "cyan underline"),
    ];
    assert_eq!(styles(&bar), shown);
    assert_eq!(text(&usage.pill("mo 1%")), "month 1%");
    assert_eq!(text(&usage.pill("30%")), "30%");

    let bar = usage.pill("a 69% · b 70% · c 89.5% · d 90% · e 100%");
    let colors: Vec<_> = styles(&bar)
        .iter()
        .filter(|(text, _)| text.ends_with('%'))
        .map(|(_, style)| style.split(' ').next().unwrap())
        .collect();
    assert_eq!(colors, ["cyan", "yellow", "yellow", "red", "red"]);

    let bar = usage.pill("today $65.99 · month $578.95");
    assert_eq!(text(&bar), "today $65.99 · month $578.95");
    assert_eq!(styles(&bar)[1], ("$65.99", "yellow underline"));

    // An event that says nothing about it changes nothing.
    usage.host.event(
        "usage.updated",
        &json!({ "tokenUsage": null, "quotaPill": null }),
    );
    assert_eq!(text(&usage.bar().unwrap()), "today $65.99 · month $578.95");
    let models = json!({ "models": [], "quotaPill": "5h 2%" });
    usage.host.event("session.models_updated", &models);
    assert_eq!(text(&usage.bar().unwrap()), "5h 2%");
    usage.host.event("session.changed", &Value::Null);
    assert_eq!(usage.bar(), None);
}

#[test]
fn the_percentages_for_yellow_and_red_are_options() {
    let options = json!({ "warn_at": 10, "alert_at": 20 });
    let mut usage = Usage::with_options("claudeAgent", &[], options);
    let bar = usage.pill("5h 9% · wk 10% · mo 20%");
    let values = [1, 4, 7].map(|at| styles(&bar)[at]);
    let colors = [
        ("9%", "cyan underline"),
        ("10%", "yellow underline"),
        ("20%", "red underline"),
    ];
    assert_eq!(values, colors);
    usage.open(quota(15.0));
    let card = card(&mut usage.host).unwrap();
    assert!(matches!(&card.rows[2], CardRow::Gauge { color, .. } if color == "yellow"));
}

#[test]
fn the_card_shows_the_windows_of_the_quota() {
    let mut usage = Usage::new("claudeAgent", &[]);
    usage.open(json!({ "quotaPill": "5h 35%", "windows": [
        { "label": "5h", "usedPercent": 35.0, "resetsAt": "2020-01-01T00:00:00Z" },
        { "label": "wk", "usedPercent": 71.0, "resetsAt": null },
        { "label": " ", "usedPercent": 95.0 },
        { "usedPercent": null, "resetsAt": "never" },
    ]}));
    let shown = [
        "Mine · big-model",
        "---",
        "5h 35% resetting soon",
        "week 71%",
        "limit 95%",
        "limit 0%",
    ];
    assert_eq!(usage.rows(), shown);
    assert_eq!(text(&usage.bar().unwrap()), "5h 35%");
    let card = card(&mut usage.host).unwrap();
    assert_eq!(
        (card.title.as_str(), card.badge.text.as_str()),
        ("Usage", "Ctrl+U")
    );
    let colors: Vec<_> = card.rows[2..]
        .iter()
        .map(|row| match row {
            CardRow::Gauge { color, .. } => color.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(colors, ["green", "yellow", "red", "green"]);
    let CardRow::Text(title) = &card.rows[0] else {
        panic!();
    };
    let looks = [
        ("Mine", "accent bold"),
        (" · ", "muted"),
        ("big-model", "fg_bright"),
    ];
    assert_eq!(styles(title), looks);
    usage.open(json!({ "windows": [{ "label": "5h", "usedPercent": 35.0 }], "stale": true }));
    let note = "From before: the harness does not answer now.";
    assert_eq!(usage.rows()[2..], ["5h 35%", note]);
    // One harness needs no tabs, and there is nothing to show all of.
    assert!(card.tabs.is_empty());
    let actions: Vec<_> = card.actions.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(actions, ["refresh"]);
}

#[test]
fn the_card_shows_what_was_spent() {
    let model =
        |n: usize| json!({ "model": format!("m{n}"), "costUsd": n, "totalTokens": n * 1000 });
    let mut spend = json!({
        "planName": "Enterprise", "teamName": "Engineering",
        "todayCostUsd": 65.8, "monthCostUsd": 578.79, "cycleEndIso": "2020-01-01T00:00:00Z",
        "topModels": [model(0), model(1), model(2), { "costUsd": 0.5 }, model(4)],
    });
    let mut usage = Usage::new("cursor", &[]);
    usage.open(json!({ "windows": [], "spend": spend, "quotaPill": "today $65.80" }));
    let shown = [
        "Plan: Enterprise · Engineering",
        "Today: $65.80",
        "Month: $578.79  resetting soon",
        "# Top Models",
        "  m0: $0.00",
        "  m1: $1.00  1k tok",
        "  m2: $2.00  2k tok",
        "  cursor: $0.50",
    ];
    assert_eq!(usage.rows()[2..], shown);
    let card = card(&mut usage.host).unwrap();
    let value = |at: usize| match &card.rows[at] {
        CardRow::Field { value, .. } => styles(value),
        other => panic!("{other:?}"),
    };
    assert_eq!(value(2), [("Enterprise · Engineering", "fg_bright")]);
    assert_eq!(value(3), [("$65.80", "yellow bold")]);
    assert_eq!(value(4)[1], ("  resetting soon", "muted"));
    assert_eq!(value(7), [("$1.00", "yellow"), ("  1k tok", "muted")]);
    assert!(matches!(&card.rows[7], CardRow::Field { label, .. } if label.style == "fg"));

    spend["planName"] = "".into();
    spend["topModels"] = json!([]);
    spend["cycleEndIso"] = Value::Null;
    usage.open(json!({ "windows": [], "spend": spend }));
    let shown = ["Team: Engineering", "Today: $65.80", "Month: $578.79"];
    assert_eq!(usage.rows()[2..], shown);
    usage.open(json!({ "windows": [], "spend": {} }));
    assert_eq!(usage.rows()[2..], ["Today: $0.00", "Month: $0.00"]);
}

#[test]
fn the_card_says_why_there_is_nothing_to_show() {
    let mut usage = Usage::new("claudeAgent", &[]);
    usage.answer(|_| Ok(json!({ "windows": [] })));
    assert_eq!(usage.bar(), None);

    let mut fresh = Usage::new("claudeAgent", &[]);
    fresh.calls();
    fresh.host.command("/usage", "");
    assert_eq!(fresh.rows()[2..], ["Loading usage limits…"]);
    fresh.answer(|_| Err("signed out".into()));
    assert_eq!(fresh.rows()[2..], ["Error: signed out"]);

    usage.open(json!({ "windows": [] }));
    let none = "No usage limits reported for this harness yet.";
    assert_eq!(usage.rows()[2..], [none]);
    let why = json!({ "windows": [], "unavailable": { "message": "Not for API keys." } });
    usage.host.event("usage.updated", &why);
    assert_eq!(usage.rows()[2..], ["Not for API keys."]);
    let card = card(&mut usage.host).unwrap();
    let CardRow::Text(row) = &card.rows[2] else {
        panic!();
    };
    assert_eq!(row[0].style, "muted");
}

#[test]
fn the_card_shows_what_the_session_has_used() {
    let mut usage = Usage::new("claudeAgent", &["codex"]);
    {
        let mut world = usage.host.world();
        world.session["tokens"] = json!({
            "turns": 3, "input": 300_000, "cached": 255_000, "output": 15_000, "reasoning": 500,
            "priced_turns": 3, "cost": 0.72, "saved": 1.15, "fast_premium": 0.02,
            "cache_percent": 85.0, "cache_expires_at": "2020-01-01T00:00:00Z",
        });
        world.session["team"] = json!({
            "executors": 2, "input": 100_000, "cached_percent": 80.0, "output": 2_000, "cost": 0.05,
        });
    }
    usage.host.command("/usage", "");
    // Nothing of it before there is an answer.
    assert_eq!(usage.rows().len(), 3);
    usage.answer(|_| Ok(quota(24.0)));
    let rows = usage.rows();
    assert_eq!(rows[3..5], ["---", "# Session Tokens & Cost"]);
    assert!(
        rows[5].starts_with("Cache: 85% hit · ○ Expired "),
        "{}",
        rows[5]
    );
    let shown = [
        "Tokens: in 300k (255k cached) · out 15k (500 reas)",
        "Est Cost: ~$0.720 API eq. · saved ~$1.15 (+$0.020 fast)",
        "+ Team: 2 executors · in 100k (80% cached) · out 2k · ~$0.050",
    ];
    assert_eq!(rows[6..], shown);
    let card = card(&mut usage.host).unwrap();
    let CardRow::Field { value, .. } = &card.rows[5] else {
        panic!();
    };
    assert_eq!(value[0].style, "green bold");
    assert_eq!(value[2].style, "red");
    let CardRow::Field { value, .. } = &card.rows[7] else {
        panic!();
    };
    let looks: Vec<_> = value.iter().map(|piece| piece.style.as_str()).collect();
    assert_eq!(looks, ["fg_bright bold", "muted", "green bold", "yellow"]);

    // It is about the session, so not beside another harness.
    usage.host.card_input(CardInput::StepTab(1));
    assert_eq!(usage.rows().len(), 3);
    usage.press("a");
    let title = "# Session Tokens & Cost (Claude)".to_string();
    assert!(usage.rows().contains(&title), "{:?}", usage.rows());

    // One executor, and only what there is.
    let mut world = usage.host.world();
    world.session["tokens"] = json!({
        "turns": 1, "input": 0, "output": 10, "priced_turns": 1, "cost": 0.001,
        "saved": 0.0001, "fast_premium": 0.001, "cache_percent": 10.0,
    });
    world.session["team"]["executors"] = 1.into();
    drop(world);
    usage.host.command("/usage", "");
    let shown = [
        "Cache: 10% hit",
        "Tokens: in 0 (0 cached) · out 10",
        "Est Cost: ~$0.0010 API eq.",
        "+ Team: 1 executor · in 100k (80% cached) · out 2k · ~$0.050",
    ];
    assert_eq!(usage.rows()[5..], shown);
}

#[test]
fn harnesses_with_a_quota_have_tabs() {
    let mut usage = Usage::new("antigravity", &["claudeAgent", "codex"]);
    let percent = |driver: &str| match driver {
        "antigravity" => Ok(quota(22.0)),
        "claudeAgent" => Ok(quota(64.0)),
        _ => Ok(quota(41.0)),
    };
    usage.answer(percent);
    usage.host.command("/usage", "");
    assert_eq!(usage.answer(percent), [("antigravity".into(), true)]);
    let card = card(&mut usage.host).unwrap();
    let tabs: Vec<_> = card
        .tabs
        .iter()
        .map(|tab| (tab.label.as_str(), tab.active, tab.selected, tab.right))
        .collect();
    let shown = [
        ("Antigravity", true, true, false),
        ("Claude", false, false, false),
        ("Codex", false, false, false),
        ("All", false, false, true),
    ];
    assert_eq!(tabs, shown);
    assert_eq!(card.badge.text, "1/3 · Ctrl+U");
    assert_eq!(usage.rows()[0], "✦ Mine  ● active · big-model");
    assert_eq!(usage.rows()[2], "5h 22%");

    // What is not known yet is asked for, once.
    usage.host.card_input(CardInput::StepTab(1));
    assert_eq!(usage.rows()[2], "Loading usage limits…");
    usage.host.card_input(CardInput::Tab(1));
    assert_eq!(usage.answer(percent), [("claudeAgent".into(), false)]);
    assert_eq!(selected_tab(&mut usage.host), "Claude");
    assert_eq!(usage.rows()[1..], ["---", "5h 64%"]);
    usage.host.card_input(CardInput::StepTab(-1));
    assert_eq!(selected_tab(&mut usage.host), "Antigravity");
    usage.host.card_input(CardInput::StepTab(-1));
    assert_eq!(selected_tab(&mut usage.host), "Codex");
    assert_eq!(usage.answer(percent), [("codex".into(), false)]);
    usage.host.card_input(CardInput::StepTab(-1));
    assert_eq!(selected_tab(&mut usage.host), "Claude");
    assert!(usage.calls().is_empty());

    // Refreshing keeps what is there on screen.
    usage.press("r");
    let asked = usage.calls();
    assert_eq!(
        (asked[0].1.as_str(), asked[0].2, asked.len()),
        ("claudeAgent", true, 1)
    );
    assert!(usage.rows()[0].ends_with("  refreshing…"));
    assert_eq!(usage.rows()[2], "5h 64%");
    usage.host.reply(asked[0].0, Ok(quota(65.0)));
    assert_eq!(usage.rows()[2], "5h 65%");
    // Only the harness of the session stands in the bar.
    assert_eq!(usage.bar(), None);

    // Opening it again starts at the harness of the session.
    usage.host.card_input(CardInput::Close);
    usage.host.command("/usage", "");
    assert_eq!(selected_tab(&mut usage.host), "Antigravity");
}

#[test]
fn all_harnesses_can_be_shown_at_once() {
    let mut usage = Usage::new("antigravity", &["claudeAgent", "codex"]);
    usage.open(quota(22.0));
    let action = |usage: &mut Usage| card(&mut usage.host).unwrap().actions[1].label.clone();
    assert_eq!(action(&mut usage), "show all");
    usage.press("a");
    assert_eq!(action(&mut usage), "single");
    assert_eq!(selected_tab(&mut usage.host), "All");
    let badge = card(&mut usage.host).unwrap().badge;
    assert_eq!(styles(&[badge]), [("All (3) · Ctrl+U", "cyan")]);
    let asked = usage.answer(|_| Ok(quota(41.0)));
    assert_eq!(
        asked,
        [("claudeAgent".into(), false), ("codex".into(), false)]
    );
    let rows = usage.rows();
    assert_eq!(rows[1..3], ["5h 22%", "---"]);
    assert!(rows[3].contains("Claude") && !rows[3].contains("active"));
    assert_eq!(rows.iter().filter(|row| *row == "5h 41%").count(), 2);
    usage.press("r");
    assert_eq!(usage.calls().len(), 3);

    // Steps lead back to one harness, next to the one that was there before.
    usage.host.card_input(CardInput::StepTab(1));
    assert_eq!(selected_tab(&mut usage.host), "Claude");
    usage.press("a");
    usage.press("a");
    assert_eq!(selected_tab(&mut usage.host), "Claude");
}

#[test]
fn harnesses_that_are_found_while_all_are_shown_are_asked_too() {
    let mut usage = Usage::new("antigravity", &["claudeAgent"]);
    usage.open(quota(22.0));
    usage.press("a");
    usage.answer(|_| Ok(quota(1.0)));
    usage.host.world().harnesses[2]["configured"] = true.into();
    usage.host.event("harnesses.updated", &Value::Null);
    let asked = usage.answer(|_| Ok(quota(2.0)));
    assert_eq!(asked, [("codex".into(), false)]);
    assert!(usage.rows().contains(&"5h 2%".into()));
}

#[test]
fn a_harness_that_nobody_knows_still_has_a_card() {
    let mut usage = Usage::new("something-else", &[]);
    usage.open(json!({ "windows": [] }));
    assert_eq!(usage.rows()[0], "Mine · big-model");
    assert!(card(&mut usage.host).unwrap().tabs.is_empty());
}

#[test]
fn the_times_on_the_card_go_on_only_while_it_is_open() {
    let mut usage = Usage::new("claudeAgent", &[]);
    usage.open(quota(1.0));
    assert!(usage.host.next_due().is_some());
    // Opened twice, there is still one timer to stop.
    usage.open(quota(1.0));
    usage.host.card_input(CardInput::Close);
    assert_eq!(usage.host.next_due(), None);
}
