//! Runs plugins, which are written in Lua. There is no terminal code in here and no I/O: what a
//! plugin wants done comes out as `Effect`s, and what it shows as a `PluginBoard`. Both are the
//! business of `tui/plugins.rs`. Why it is built this way: `docs/customization.md`.

mod api;
mod files;
#[cfg(test)]
mod tests;
mod view;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Function, HookTriggers, IntoLuaMulti, Lua, VmState};
use serde_json::Value;

use crate::state::plugins::{CardInput, PluginBoard, PluginCommand, PluginInfo, PluginItem};
use crate::state::settings::Settings;

pub use api::about_harness;
pub use files::{built_in_source, find_plugins, Source, BUILT_IN};

/// How long one call into a plugin may take. The interface waits for it.
const CALL_LIMIT: Duration = Duration::from_millis(400);
/// Lua instructions between two looks at the clock. Few, as one of them can copy megabytes.
const CLOCK_EVERY: u32 = 1_000;
/// A plugin that takes too long this often within `STUCK_WITHIN` leaves no time for the user.
const STUCK_AFTER: usize = 5;
const STUCK_WITHIN: Duration = Duration::from_secs(15);
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;
/// What a plugin may want done within a second, and what it may log. A command that runs itself, or
/// an event handler that causes its own event, would go on for ever.
const MAX_EFFECTS: usize = 50;
const MAX_LOGS: usize = 1000;
/// Timers, and event handlers. A card that starts one each time it is made would double them.
const MAX_REGISTERED: usize = 200;

/// A command that a plugin wants to run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSpec {
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub stdin: Option<String>,
    pub timeout: Duration,
}

/// What a plugin wants done. `id` goes along with the answer to `PluginHost::reply`.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Toast(String),
    /// Runs a command such as `/compact`, as if it was typed.
    Slash(String),
    /// Puts text into the composer.
    Compose(String),
    Run {
        id: u64,
        spec: RunSpec,
    },
    /// Calls a method of the bridge.
    Call {
        id: u64,
        method: String,
        params: Value,
    },
    Log {
        plugin: String,
        text: String,
    },
    OpenCard,
    CloseCard,
}

/// What plugins can look at. It is set before each call into them.
#[derive(Debug, Default)]
pub struct World {
    /// What `eixo.session()` returns.
    pub session: Value,
    /// What `eixo.harnesses()` returns.
    pub harnesses: Value,
    pub shortcuts: BTreeMap<String, String>,
    /// Whether a plugin has called that.
    pub harnesses_asked: bool,
    /// When the bridge was asked for them last.
    pub harnesses_sought: Option<Instant>,
    /// Names of commands that plugins cannot take, without the slash.
    pub reserved: Vec<&'static str>,
}

/// What all plugins share.
#[derive(Default)]
struct Shared {
    world: World,
    /// The commands of all plugins.
    commands: Vec<PluginCommand>,
    last_id: u64,
}

struct Timer {
    id: u64,
    due: Instant,
    /// None for one that goes off once.
    every: Option<Duration>,
    run: Function,
}

/// What a plugin has registered, and what it wants done.
#[derive(Default)]
struct Registry {
    effects: Vec<Effect>,
    items: BTreeMap<String, (PluginItem, Option<Function>)>,
    commands: Vec<(String, Function)>,
    handlers: Vec<(String, Function)>,
    timers: Vec<Timer>,
    replies: HashMap<u64, Function>,
    /// What `eixo.open` was given: a table, or a function that returns one.
    view: Option<mlua::Value>,
    card: Option<view::OpenCard>,
}

impl Registry {
    /// Notes what is to be done. False if so much waits already that it would be left out anyway.
    fn want(&mut self, effect: Effect) -> bool {
        let has_room = self.effects.len() <= MAX_EFFECTS + MAX_LOGS;
        if has_room {
            self.effects.push(effect);
        }
        has_room
    }

    /// What a timer runs. One that repeats is set anew, the others are gone.
    fn take_due(&mut self, id: u64, now: Instant) -> Option<Function> {
        let at = self.timers.iter().position(|timer| timer.id == id)?;
        let Some(every) = self.timers[at].every else {
            return Some(self.timers.remove(at).run);
        };
        // Counted from now, so that a laptop that slept does not catch up.
        self.timers[at].due = now + every;
        Some(self.timers[at].run.clone())
    }
}

/// When the call that runs now has to be done.
type Deadline = Rc<Cell<Option<Instant>>>;

fn is_over(deadline: &Deadline) -> bool {
    deadline.get().is_some_and(|at| Instant::now() > at)
}

fn took_too_long() -> mlua::Error {
    let limit = CALL_LIMIT.as_millis();
    mlua::Error::runtime(format!("took longer than {limit} ms"))
}

/// How much a plugin has wanted since a moment less than a second ago.
struct Spent {
    since: Instant,
    effects: usize,
    logs: usize,
}

impl Spent {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            effects: 0,
            logs: 0,
        }
    }

    /// Counts an effect. False if it is one too many.
    fn allows(&mut self, effect: &Effect) -> bool {
        if self.since.elapsed() > Duration::from_secs(1) {
            *self = Self::new();
        }
        let (count, limit) = match effect {
            Effect::Log { .. } => (&mut self.logs, MAX_LOGS),
            _ => (&mut self.effects, MAX_EFFECTS),
        };
        *count += 1;
        *count <= limit
    }
}

struct Plugin {
    name: String,
    lua: Lua,
    registry: Rc<RefCell<Registry>>,
    deadline: Deadline,
    spent: Spent,
    /// When it took too long lately.
    overruns: RefCell<Vec<Instant>>,
}

impl Plugin {
    /// Takes away what makes it run by itself, if it did nothing but take too long.
    fn stop_if_stuck(&self) -> mlua::Result<()> {
        let mut overruns = self.overruns.borrow_mut();
        overruns.retain(|at| at.elapsed() < STUCK_WITHIN);
        if overruns.len() < STUCK_AFTER {
            return Ok(());
        }
        overruns.clear();
        let mut registry = self.registry.borrow_mut();
        registry.timers.clear();
        registry.handlers.clear();
        registry.replies.clear();
        Err(mlua::Error::runtime(
            "took too long again and again, so its timers and events are off until a plugin file is saved",
        ))
    }
}

#[derive(Default)]
pub struct PluginHost {
    plugins: Vec<Plugin>,
    shared: Rc<RefCell<Shared>>,
    list: Vec<PluginInfo>,
    /// What there is to say about plugins, also about those that did not start.
    effects: Vec<Effect>,
    /// Whether the board may differ from the one taken last.
    changed: bool,
}

impl PluginHost {
    /// Starts the plugins anew. Those that run now are gone with all they show.
    pub fn load(&mut self, sources: Vec<Source>, settings: &Settings) {
        self.plugins.clear();
        self.list.clear();
        self.shared.borrow_mut().commands.clear();
        self.changed = true;
        for source in sources {
            let enabled = settings.plugin_enabled(&source.name);
            self.list.push(PluginInfo {
                name: source.name.clone(),
                path: source.path.clone(),
                enabled,
                error: None,
            });
            if !enabled {
                continue;
            }
            if let Some(error) = &source.error {
                self.failed(&source.name, mlua::Error::runtime(error));
                continue;
            }
            let options = settings
                .plugins
                .get(&source.name)
                .map(|p| p.options.clone());
            let options = Value::Object(options.unwrap_or_default());
            if let Err(e) = self.start(&source, options) {
                self.failed(&source.name, e);
            }
        }
    }

    fn start(&mut self, source: &Source, options: Value) -> mlua::Result<()> {
        let lua = Lua::new();
        lua.set_memory_limit(MEMORY_LIMIT)?;
        let plugin = Plugin {
            name: source.name.clone(),
            registry: Rc::default(),
            deadline: Rc::default(),
            spent: Spent::new(),
            overruns: RefCell::default(),
            lua,
        };
        let deadline = plugin.deadline.clone();
        let triggers = HookTriggers::new().every_nth_instruction(CLOCK_EVERY);
        plugin
            .lua
            .set_global_hook(triggers, move |_, _| match is_over(&deadline) {
                true => Err(took_too_long()),
                false => Ok(VmState::Continue),
            })?;

        api::install(&plugin, source, options, &self.shared)?;
        let chunk = plugin.lua.load(source.code.as_str());
        let main = chunk
            .set_name(format!("@{}", source.place()))
            .into_function()?;
        self.plugins.push(plugin);
        self.call(self.plugins.len() - 1, main, ());
        Ok(())
    }

    fn failed(&mut self, name: &str, error: mlua::Error) {
        let text = error_text(&error);
        let Some(info) = self.list.iter_mut().find(|p| p.name == name) else {
            return;
        };
        self.changed = true;
        // One that fails every second should not say so every second.
        if info.error.as_ref() == Some(&text) {
            return;
        }
        info.error = Some(text.clone());
        let first = text.lines().next().unwrap_or_default();
        self.effects
            .push(Effect::Toast(format!("Plugin {name}: {first}")));
        let plugin = name.into();
        self.effects.push(Effect::Log { plugin, text });
    }

    /// Runs a function of a plugin, and then makes its card anew if it has one open.
    fn call(&mut self, at: usize, run: Function, args: impl IntoLuaMulti) {
        self.within_limit(at, || run.call::<()>(args));
    }

    /// Makes the open card anew, as what it is made from may have changed.
    pub fn draw_card(&mut self) {
        for at in 0..self.plugins.len() {
            if self.plugins[at].registry.borrow().view.is_some() {
                self.within_limit(at, || Ok(()));
            }
        }
    }

    fn within_limit(&mut self, at: usize, run: impl FnOnce() -> mlua::Result<()>) {
        self.changed = true;
        let result = self.timed(at, run);
        // Also after an error, as the plugin may have opened a card before it.
        let drawn = self.make_card(at);
        for result in [result.and(drawn), self.plugins[at].stop_if_stuck()] {
            if let Err(e) = result {
                let name = self.plugins[at].name.clone();
                self.failed(&name, e);
            }
        }
    }

    fn timed<T>(&self, at: usize, run: impl FnOnce() -> mlua::Result<T>) -> mlua::Result<T> {
        let Plugin {
            deadline, overruns, ..
        } = &self.plugins[at];
        deadline.set(Some(Instant::now() + CALL_LIMIT));
        let result = run();
        if is_over(deadline) {
            overruns.borrow_mut().push(Instant::now());
        }
        deadline.set(None);
        result
    }

    fn make_card(&mut self, at: usize) -> mlua::Result<()> {
        let plugin = &self.plugins[at];
        let Some(view) = plugin.registry.borrow().view.clone() else {
            return Ok(());
        };
        let drawn = self.timed(at, || view::read_card(view));
        let mut registry = plugin.registry.borrow_mut();
        match drawn {
            Ok(mut open) => {
                open.card.plugin = plugin.name.clone();
                open.follow(registry.card.as_ref());
                registry.card = Some(open);
                drop(registry);
                self.close_cards_but(at);
                Ok(())
            }
            Err(e) => {
                registry.view = None;
                registry.effects.retain(|e| *e != Effect::OpenCard);
                if registry.card.take().is_some() {
                    registry.effects.push(Effect::CloseCard);
                }
                Err(e)
            }
        }
    }

    /// There is one card at a time.
    fn close_cards_but(&mut self, at: usize) {
        for other in (0..self.plugins.len()).filter(|other| *other != at) {
            let plugin = &self.plugins[other];
            let mut registry = plugin.registry.borrow_mut();
            registry.view = None;
            let card = registry.card.take();
            drop(registry);
            let Some(on_close) = card.and_then(|open| open.answer(CardInput::Close)) else {
                continue;
            };
            let result = self.timed(other, || on_close.call::<()>(()));
            // Two plugins that open their cards in there would replace each other for ever.
            let mut registry = plugin.registry.borrow_mut();
            registry.view = None;
            registry.effects.retain(|e| *e != Effect::OpenCard);
            drop(registry);
            if let Err(e) = result {
                let name = plugin.name.clone();
                self.failed(&name, e);
            }
        }
    }

    pub fn world(&self) -> std::cell::RefMut<'_, World> {
        std::cell::RefMut::map(self.shared.borrow_mut(), |shared| &mut shared.world)
    }

    /// Whether any plugin wants to know of an event.
    pub fn listens(&self, event: &str) -> bool {
        self.plugins.iter().any(|plugin| {
            let registry = plugin.registry.borrow();
            registry.handlers.iter().any(|(name, _)| hears(name, event))
        })
    }

    pub fn event(&mut self, event: &str, payload: &Value) {
        for at in 0..self.plugins.len() {
            let registry = self.plugins[at].registry.borrow();
            let handlers = registry.handlers.iter();
            let handlers: Vec<Function> = handlers
                .filter(|(name, _)| hears(name, event))
                .map(|(_, run)| run.clone())
                .collect();
            drop(registry);
            for run in handlers {
                let payload = self.to_lua(at, payload);
                self.call(at, run, (payload, event));
            }
        }
    }

    fn to_lua(&self, at: usize, value: &Value) -> mlua::Value {
        api::to_lua(&self.plugins[at].lua, value).unwrap_or(mlua::Value::Nil)
    }

    /// Runs `/name arg`. False if no plugin has such a command.
    pub fn command(&mut self, name: &str, arg: &str) -> bool {
        let found = self.plugins.iter().enumerate().find_map(|(at, plugin)| {
            let registry = plugin.registry.borrow();
            let command = registry.commands.iter().find(|(own, _)| own == name);
            command.map(|(_, run)| (at, run.clone()))
        });
        let Some((at, run)) = found else {
            return false;
        };
        self.call(at, run, arg);
        true
    }

    /// The answer to `Effect::Run` or `Effect::Call`. One of a plugin that is gone goes nowhere.
    pub fn reply(&mut self, id: u64, result: Result<Value, String>) {
        for at in 0..self.plugins.len() {
            let run = self.plugins[at].registry.borrow_mut().replies.remove(&id);
            let Some(run) = run else {
                continue;
            };
            let (value, error) = match &result {
                Ok(value) => (self.to_lua(at, value), None),
                Err(e) => (mlua::Value::Nil, Some(e.as_str())),
            };
            return self.call(at, run, (value, error));
        }
    }

    /// When the next timer goes off.
    pub fn next_due(&self) -> Option<Instant> {
        let of_plugin = |plugin: &Plugin| {
            let registry = plugin.registry.borrow();
            registry.timers.iter().map(|timer| timer.due).min()
        };
        self.plugins.iter().filter_map(of_plugin).min()
    }

    pub fn run_timers(&mut self, now: Instant) {
        for at in 0..self.plugins.len() {
            let registry = self.plugins[at].registry.clone();
            let timers = registry.borrow();
            let due = timers.timers.iter().filter(|timer| timer.due <= now);
            let due: Vec<u64> = due.map(|timer| timer.id).collect();
            drop(timers);
            for id in due {
                // One of the others may have cancelled it.
                let run = registry.borrow_mut().take_due(id, now);
                if let Some(run) = run {
                    self.call(at, run, ());
                }
            }
        }
    }

    pub fn item_clicked(&mut self, item: &str) {
        for at in 0..self.plugins.len() {
            let registry = self.plugins[at].registry.borrow();
            let run = registry.items.get(item).and_then(|(_, run)| run.clone());
            drop(registry);
            if let Some(run) = run {
                self.call(at, run, ());
            }
        }
    }

    pub fn card_input(&mut self, input: CardInput) {
        let open = |plugin: &Plugin| plugin.registry.borrow().card.is_some();
        let Some(at) = self.plugins.iter().position(open) else {
            return;
        };
        let mut registry = self.plugins[at].registry.borrow_mut();
        let run = registry.card.as_ref().and_then(|open| open.answer(input));
        if input == CardInput::Close {
            registry.view = None;
            registry.card = None;
            self.changed = true;
        }
        drop(registry);
        if let Some(run) = run {
            self.call(at, run, ());
        }
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        let mut wanted = Vec::new();
        let mut greedy = Vec::new();
        for plugin in &mut self.plugins {
            let mut registry = plugin.registry.borrow_mut();
            for effect in std::mem::take(&mut registry.effects) {
                if plugin.spent.allows(&effect) {
                    wanted.push(effect);
                    continue;
                }
                if let Effect::Run { id, .. } | Effect::Call { id, .. } = effect {
                    registry.replies.remove(&id);
                }
                greedy.push(plugin.name.clone());
            }
        }
        greedy.dedup();
        for name in greedy {
            let text = "wants too much at once, some of it is left out";
            self.failed(&name, mlua::Error::runtime(text));
        }
        wanted.append(&mut self.effects);
        wanted
    }

    /// All that plugins show, if it may have changed since this was asked last.
    pub fn board(&mut self) -> Option<PluginBoard> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        let mut board = PluginBoard {
            commands: self.shared.borrow().commands.clone(),
            list: self.list.clone(),
            ..Default::default()
        };
        for plugin in &self.plugins {
            let registry = plugin.registry.borrow();
            for (name, (item, _)) in &registry.items {
                board.items.insert(name.clone(), item.clone());
            }
            if let Some(open) = &registry.card {
                board.card = Some(open.card.clone());
            }
        }
        Some(board)
    }
}

fn hears(handler: &str, event: &str) -> bool {
    handler == event || handler == "*"
}

/// An error of a plugin without what only helps to debug mlua.
fn error_text(error: &mlua::Error) -> String {
    let text = match error {
        mlua::Error::CallbackError { cause, .. } => error_text(cause),
        mlua::Error::RuntimeError(text) => text.clone(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        other => other.to_string(),
    };
    let text = text.split("\nstack traceback:").next().unwrap_or(&text);
    crate::ui::text::sanitize_terminal_text(text)
}
