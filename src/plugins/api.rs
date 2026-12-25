//! The table `eixo` that plugins use. `skills/customize-eixo/plugins.md` describes it to those who
//! write one, so keep the two together.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mlua::serde::SerializeOptions;
use mlua::{Function, Lua, LuaSerdeExt, LuaString, MultiValue, Table, Value, Variadic};
use serde_json::json;

use super::view::read_pieces;
use super::{is_over, took_too_long};
use super::{Deadline, Effect, Plugin, Registry, RunSpec, Shared, Source, Timer, MAX_REGISTERED};
use crate::state::plugins::{ItemClick, PluginCommand, PluginItem};
use crate::ui::keybindings::resolve_shortcut_for_target;
use crate::ui::layout::harness_icon;
use crate::ui::modal::{harness_color_role, harness_short_label};
use crate::ui::overlays::{
    format_cache_expiry_status, format_reset_countdown, format_tok_short, format_usd, CacheWarmth,
};

const DEFAULT_RUN_TIMEOUT_SECS: f64 = 30.0;
const MIN_RUN_TIMEOUT_SECS: f64 = 0.1;
/// A timer that goes off all the time would keep the interface from anything else.
const MIN_TIMER_SECS: f64 = 0.25;
/// The same for one that sets itself anew.
const MIN_DELAY_SECS: f64 = 0.05;
const MAX_TIMER_SECS: f64 = 1e9;
/// What the log keeps of each thing that is printed.
const MAX_PRINT_BYTES: usize = 64 * 1024;

type Reg = Rc<RefCell<Registry>>;

/// A value for Lua. `null` is `nil`, not something that counts as true.
pub(super) fn to_lua(lua: &Lua, value: &serde_json::Value) -> mlua::Result<Value> {
    let options = SerializeOptions::new()
        .serialize_none_to_null(false)
        .serialize_unit_to_null(false);
    lua.to_value_with(value, options)
}

fn wrong(text: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(text)
}

fn has_room(count: usize, what: &str) -> mlua::Result<()> {
    match count < MAX_REGISTERED {
        true => Ok(()),
        false => Err(wrong(format!("has {count} {what}, and starts more"))),
    }
}

fn next_id(shared: &Rc<RefCell<Shared>>) -> u64 {
    let mut shared = shared.borrow_mut();
    shared.last_id += 1;
    shared.last_id
}

fn now_secs() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs() as i64)
}

/// Takes away what would freeze the interface, end it, or write over it.
fn restrict(lua: &Lua, registry: &Reg, plugin: &str) -> mlua::Result<()> {
    let globals = lua.globals();
    let os: Table = globals.get("os")?;
    for name in ["execute", "exit"] {
        os.set(name, Value::Nil)?;
    }
    let io: Table = globals.get("io")?;
    for name in [
        "popen", "read", "write", "input", "output", "stdin", "stdout", "stderr", "close",
    ] {
        io.set(name, Value::Nil)?;
    }
    // Without a file these read what the user types.
    for (table, name) in [(&io, "lines"), (&globals, "dofile"), (&globals, "loadfile")] {
        let real: Function = table.get(name)?;
        let of_file = move |_: &Lua, args: Variadic<Value>| match args.first() {
            Some(Value::String(_)) => real.call::<MultiValue>(args),
            _ => Err(wrong(format!("{name} needs a file"))),
        };
        table.set(name, lua.create_function(of_file)?)?;
    }
    let (registry, plugin) = (registry.clone(), plugin.to_string());
    let print = lua.create_function(move |lua, args: Variadic<Value>| {
        let show: Function = lua.globals().get("tostring")?;
        let mut out = String::new();
        for (idx, arg) in args.iter().enumerate() {
            if idx > 0 {
                if out.len() >= MAX_PRINT_BYTES {
                    break;
                }
                out.push('\t');
            }
            let word = show.call::<LuaString>(arg)?;
            let remaining = MAX_PRINT_BYTES.saturating_sub(out.len());
            if remaining == 0 {
                break;
            }
            let raw = word.as_bytes();
            let slice = &raw[..raw.len().min(remaining)];
            out.push_str(&String::from_utf8_lossy(slice));
        }
        registry.borrow_mut().want(Effect::Log {
            plugin: plugin.clone(),
            text: out,
        });
        Ok(())
    })?;
    globals.set("print", print)
}

/// A plugin that takes too long cannot go on by catching the error that stops it
/// or by hopping through short-lived coroutines.
const STRICT_PCALL: &str = r#"
local check = ...
for _, name in ipairs({ "pcall", "xpcall" }) do
  local real = _G[name]
  local function checked(...)
    check()
    return ...
  end
  _G[name] = function(...) return checked(real(...)) end
end
if type(coroutine) == "table" and type(coroutine.resume) == "function" then
  local real_resume = coroutine.resume
  local function checked(...)
    check()
    return ...
  end
  coroutine.resume = function(...)
    check()
    return checked(real_resume(...))
  end
end
"#;

fn stop_for_good(lua: &Lua, deadline: &Deadline) -> mlua::Result<()> {
    let deadline = deadline.clone();
    let check = lua.create_function(move |_, ()| match is_over(&deadline) {
        true => Err(took_too_long()),
        false => Ok(()),
    })?;
    lua.load(STRICT_PCALL).set_name("=pcall").call(check)
}

pub(super) fn install(
    plugin: &Plugin,
    source: &Source,
    options: serde_json::Value,
    shared: &Rc<RefCell<Shared>>,
) -> mlua::Result<()> {
    let lua = &plugin.lua;
    let registry = &plugin.registry;
    let name = &plugin.name;
    restrict(lua, registry, name)?;
    stop_for_good(lua, &plugin.deadline)?;

    let eixo = lua.create_table()?;
    eixo.set("name", name.as_str())?;
    eixo.set("options", to_lua(lua, &options)?)?;
    // The files of a plugin that is a folder, and never those of the project we run in.
    let mut own_files = String::new();
    if let Some(path) = &source.path {
        let dir = path.parent().unwrap_or(path).to_string_lossy();
        eixo.set("dir", &*dir)?;
        if path.ends_with("init.lua") {
            own_files = format!("{dir}/?.lua");
        }
    }
    let package: Table = lua.globals().get("package")?;
    package.set("path", own_files)?;
    what_it_shows(&eixo, lua, registry, name)?;
    when_it_runs(&eixo, lua, registry, name, shared)?;
    what_it_does(&eixo, lua, registry, shared)?;
    what_it_knows(&eixo, lua, shared)?;
    lua.globals().set("eixo", eixo)
}

/// The bar and cards.
fn what_it_shows(eixo: &Table, lua: &Lua, registry: &Reg, plugin: &str) -> mlua::Result<()> {
    let (reg, plugin) = (registry.clone(), plugin.to_string());
    let bar = move |_: &Lua, (content, options): (Value, Option<Table>)| {
        let pieces = read_pieces(content)?;
        let mut name = plugin.clone();
        let mut item = PluginItem {
            pieces,
            click: ItemClick::Nothing,
        };
        let mut run = None;
        if let Some(options) = options {
            if let Some(part) = options.get::<Option<String>>("part")? {
                name = format!("{plugin}.{part}");
            }
            match options.get::<Value>("click")? {
                Value::Nil => {}
                Value::Function(function) => {
                    item.click = ItemClick::Callback;
                    run = Some(function);
                }
                target => item.click = ItemClick::Target(target.to_string()?),
            }
        }
        let mut registry = reg.borrow_mut();
        match item.pieces.is_empty() {
            true => registry.items.remove(&name),
            false => registry.items.insert(name, (item, run)),
        };
        Ok(())
    };
    eixo.set("bar", lua.create_function(bar)?)?;

    let reg = registry.clone();
    let open = move |_: &Lua, view: Value| {
        if !matches!(view, Value::Table(_) | Value::Function(_)) {
            return Err(wrong(
                "eixo.open needs a table, or a function that returns one",
            ));
        }
        let mut registry = reg.borrow_mut();
        registry.view = Some(view);
        registry.want(Effect::OpenCard);
        Ok(())
    };
    eixo.set("open", lua.create_function(open)?)?;
    let reg = registry.clone();
    let close = move |_: &Lua, ()| {
        let mut registry = reg.borrow_mut();
        if registry.view.take().is_some() {
            registry.card = None;
            registry.want(Effect::CloseCard);
        }
        Ok(())
    };
    eixo.set("close", lua.create_function(close)?)?;
    let reg = registry.clone();
    let is_open = move |_: &Lua, ()| Ok(reg.borrow().view.is_some());
    eixo.set("is_open", lua.create_function(is_open)?)
}

/// Commands, events and timers.
fn when_it_runs(
    eixo: &Table,
    lua: &Lua,
    registry: &Reg,
    plugin: &str,
    shared: &Rc<RefCell<Shared>>,
) -> mlua::Result<()> {
    let (reg, all, plugin) = (registry.clone(), shared.clone(), plugin.to_string());
    let command = move |_: &Lua, spec: Table| {
        let name: String = spec.get("name")?;
        let name = name.trim_start_matches('/').to_ascii_lowercase();
        let is_word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        if name.is_empty() || !name.chars().all(is_word) {
            return Err(wrong("a command has a name of letters, digits, - and _"));
        }
        let run: Function = spec.get("run")?;
        let command = PluginCommand {
            plugin: plugin.clone(),
            name: format!("/{name}"),
            description: crate::ui::text::sanitize_terminal_text(
                &spec
                    .get::<Option<String>>("description")?
                    .unwrap_or_default(),
            ),
            shortcut: crate::ui::text::sanitize_terminal_text(
                &spec.get::<Option<String>>("shortcut")?.unwrap_or_default(),
            ),
        };
        let mut shared = all.borrow_mut();
        if shared.world.reserved.contains(&name.as_str()) {
            return Err(wrong(format!("/{name} is a command of eixo")));
        }
        let name = command.name.clone();
        let mut registry = reg.borrow_mut();
        match shared.commands.iter_mut().find(|other| other.name == name) {
            Some(other) if other.plugin != plugin => {
                let owner = &other.plugin;
                return Err(wrong(format!("{name} is a command of the plugin {owner}")));
            }
            Some(other) => {
                *other = command;
                registry.commands.retain(|(own, _)| *own != name);
            }
            None => shared.commands.push(command),
        }
        registry.commands.push((name, run));
        Ok(())
    };
    eixo.set("command", lua.create_function(command)?)?;

    let reg = registry.clone();
    let on = move |_: &Lua, (event, run): (String, Function)| {
        let handlers = &mut reg.borrow_mut().handlers;
        has_room(handlers.len(), "event handlers")?;
        handlers.push((event, run));
        Ok(())
    };
    eixo.set("on", lua.create_function(on)?)?;

    for (name, repeats) in [("every", true), ("after", false)] {
        let (reg, shared) = (registry.clone(), shared.clone());
        let timer = move |lua: &Lua, (secs, run): (f64, Function)| {
            let least = if repeats {
                MIN_TIMER_SECS
            } else {
                MIN_DELAY_SECS
            };
            // `max` also takes care of a number that is none.
            let wait = Duration::from_secs_f64(secs.max(least).min(MAX_TIMER_SECS));
            let id = next_id(&shared);
            // Check capacity and allocate the cancel closure BEFORE mutably borrowing `reg`
            // so Lua 5.4 incremental GC (`__gc`) cannot re-enter and trigger `BorrowMutError`
            // or leak an uncancellable timer on OOM.
            has_room(reg.borrow().timers.len(), "timers")?;
            let cancel_reg = reg.clone();
            let cancel = lua.create_function(move |_, ()| {
                cancel_reg
                    .borrow_mut()
                    .timers
                    .retain(|timer| timer.id != id);
                Ok(())
            })?;
            let mut registry = reg.borrow_mut();
            has_room(registry.timers.len(), "timers")?;
            registry.timers.push(Timer {
                id,
                due: Instant::now() + wait,
                every: repeats.then_some(wait),
                run,
            });
            Ok(cancel)
        };
        eixo.set(name, lua.create_function(timer)?)?;
    }
    Ok(())
}

/// What goes out: messages, commands, calls.
fn what_it_does(
    eixo: &Table,
    lua: &Lua,
    registry: &Reg,
    shared: &Rc<RefCell<Shared>>,
) -> mlua::Result<()> {
    let says: [(&str, fn(String) -> Effect); 3] = [
        ("toast", Effect::Toast),
        ("slash", Effect::Slash),
        ("compose", Effect::Compose),
    ];
    for (name, effect) in says {
        let reg = registry.clone();
        let say = move |_: &Lua, text: String| {
            reg.borrow_mut().want(effect(text));
            Ok(())
        };
        eixo.set(name, lua.create_function(say)?)?;
    }

    let (reg, all) = (registry.clone(), shared.clone());
    // `run(command, [options], [callback])`.
    let run = move |_: &Lua, (command, second, third): (Value, Value, Option<Function>)| {
        let argv = match command {
            Value::Table(argv) => argv.sequence_values().collect::<mlua::Result<_>>()?,
            Value::String(line) => vec!["sh".to_string(), "-c".into(), line.to_str()?.to_string()],
            _ => Vec::new(),
        };
        if argv.is_empty() {
            return Err(wrong("eixo.run needs a command, as text or as a list"));
        }
        let (options, callback) = match second {
            Value::Function(callback) => (None, Some(callback)),
            Value::Table(options) => (Some(options), third),
            _ => (None, third),
        };
        let mut spec = RunSpec {
            argv,
            cwd: None,
            stdin: None,
            timeout: Duration::from_secs_f64(DEFAULT_RUN_TIMEOUT_SECS),
        };
        if let Some(options) = options {
            spec.cwd = options.get("cwd")?;
            spec.stdin = options.get("stdin")?;
            if let Some(secs) = options.get::<Option<f64>>("timeout")? {
                let secs = secs.clamp(MIN_RUN_TIMEOUT_SECS, MAX_TIMER_SECS);
                spec.timeout = Duration::try_from_secs_f64(secs).map_err(wrong)?;
            }
        }
        let id = next_id(&all);
        let mut registry = reg.borrow_mut();
        if registry.want(Effect::Run { id, spec }) {
            registry.replies.extend(callback.map(|run| (id, run)));
        }
        Ok(())
    };
    eixo.set("run", lua.create_function(run)?)?;

    let (reg, all) = (registry.clone(), shared.clone());
    let call = move |lua: &Lua, (method, params, callback): (String, Value, Option<Function>)| {
        let params = match params {
            Value::Nil => json!({}),
            params => lua.from_value(params)?,
        };
        let id = next_id(&all);
        let mut registry = reg.borrow_mut();
        if registry.want(Effect::Call { id, method, params }) {
            registry.replies.extend(callback.map(|run| (id, run)));
        }
        Ok(())
    };
    eixo.set("call", lua.create_function(call)?)
}

/// What there is to know, and ways to write it.
fn what_it_knows(eixo: &Table, lua: &Lua, shared: &Rc<RefCell<Shared>>) -> mlua::Result<()> {
    let all = shared.clone();
    let session = move |lua: &Lua, ()| {
        let session = all.borrow().world.session.clone();
        to_lua(lua, &session)
    };
    eixo.set("session", lua.create_function(session)?)?;
    let all = shared.clone();
    let harnesses = move |lua: &Lua, ()| {
        let mut shared = all.borrow_mut();
        shared.world.harnesses_asked = true;
        let harnesses = shared.world.harnesses.clone();
        drop(shared);
        to_lua(lua, &harnesses)
    };
    eixo.set("harnesses", lua.create_function(harnesses)?)?;
    let harness = |lua: &Lua, id: String| to_lua(lua, &about_harness(&id));
    eixo.set("harness", lua.create_function(harness)?)?;
    let all = shared.clone();
    let key = move |_: &Lua, target: String| {
        let shared = all.borrow();
        let (keys, commands) = (&shared.world.shortcuts, &shared.commands);
        Ok(resolve_shortcut_for_target(&target, keys, commands))
    };
    eixo.set("key", lua.create_function(key)?)?;

    let fmt = lua.create_table()?;
    let tokens = |_: &Lua, n: f64| Ok(format_tok_short(n.max(0.0) as u64));
    fmt.set("tokens", lua.create_function(tokens)?)?;
    let usd = |_: &Lua, n: f64| Ok(format_usd(n));
    fmt.set("usd", lua.create_function(usd)?)?;
    let countdown = |_: &Lua, iso: String| Ok(format_reset_countdown(&iso, now_secs()));
    fmt.set("countdown", lua.create_function(countdown)?)?;
    let expiry = |_: &Lua, iso: String| {
        let (text, warmth) = match format_cache_expiry_status(&iso, now_secs()) {
            Some(status) => status,
            None => return Ok((None, None)),
        };
        let state = match warmth {
            CacheWarmth::Warm => "warm",
            CacheWarmth::ExpiringSoon => "soon",
            CacheWarmth::Expired => "expired",
        };
        Ok((Some(text), Some(state)))
    };
    fmt.set("expiry", lua.create_function(expiry)?)?;
    eixo.set("fmt", fmt)?;

    let json = lua.create_table()?;
    let encode = |lua: &Lua, value: Value| {
        let value: serde_json::Value = lua.from_value(value)?;
        Ok(value.to_string())
    };
    json.set("encode", lua.create_function(encode)?)?;
    let decode = |lua: &Lua, text: String| {
        let value = serde_json::from_str(&text).map_err(wrong)?;
        to_lua(lua, &value)
    };
    json.set("decode", lua.create_function(decode)?)?;
    eixo.set("json", json)
}

/// How a harness is shown everywhere.
pub fn about_harness(id: &str) -> serde_json::Value {
    json!({
        "id": id,
        "name": harness_short_label(id),
        "icon": harness_icon(id),
        "color": harness_color_role(id),
    })
}
