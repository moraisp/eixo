//! Between the plugins and the rest: tells them what happens, carries out what they want, and runs
//! the commands whose output is in the bar. The Lua side is in `src/plugins/`.

use std::io::Write;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::plugins::{find_plugins, Effect, RunSpec, World};
use crate::state::bar::BarEntry;
use crate::state::plugins::PluginCard;
use crate::state::watch::{plugins_stamp, settings_stamp};
use crate::ui::modal::harness_short_label;
use crate::ui::theme::Theme;

const BAR_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// What is kept of the output of a command.
const MAX_OUTPUT_BYTES: u64 = 1024 * 1024;
const MAX_BAR_OUTPUT_CHARS: usize = 200;
const MAX_LOG_BYTES: u64 = 512 * 1024;
const HARNESSES_RETRY: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub(crate) enum PluginMsg {
    Command {
        name: String,
        arg: String,
    },
    ItemClicked(String),
    Card(CardInput),
    Reply {
        id: u64,
        result: Result<Value, String>,
    },
    /// A command of the bar is done.
    BarOutput {
        command: String,
        text: String,
    },
    /// The settings of plugins have changed.
    Reload,
}

/// A command whose output is in the bar.
pub(super) struct BarJob {
    command: String,
    every: Duration,
    /// None while it runs.
    due: Option<Instant>,
}

/// The files of the user as they were read last.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct ConfigStamps {
    settings: u64,
    plugins: u64,
}

impl ConfigStamps {
    pub(super) fn now() -> Self {
        Self {
            settings: settings_stamp(),
            plugins: plugins_stamp(),
        }
    }
}

pub(crate) fn plugins_log_path() -> PathBuf {
    default_data_dir().join("plugins.log")
}

impl Ui {
    /// Starts the plugins, or starts them anew. Only the main session has any.
    pub(super) fn load_plugins(&mut self) {
        if self.app.role != PaneRole::Main {
            return;
        }
        self.show_world();
        self.plugins.load(find_plugins(), &self.app.settings);
        self.settle_plugins();
    }

    /// Sets what plugins can look at.
    pub(super) fn show_world(&mut self) {
        let world = world_of(&self.app);
        let mut shown = self.plugins.world();
        *shown = World {
            harnesses_asked: shown.harnesses_asked,
            harnesses_sought: shown.harnesses_sought,
            ..world
        };
    }

    /// Tells the plugins what has happened. True if they show something else now.
    pub(super) fn run_plugins(&mut self) -> bool {
        self.sync_bar_jobs();
        if self.app.plugins.list.is_empty() {
            return false;
        }
        let mut changed = false;
        let has_card = self.app.plugins.card.is_some();
        if has_card && self.app.overlay != Overlay::Plugin {
            // Something else is open, or nothing is.
            changed |= self.on_plugin_msg(PluginMsg::Card(CardInput::Close));
        }
        let events = std::mem::take(&mut self.app.plugin_events);
        if !events.is_empty() {
            self.show_world();
            for (event, payload) in events {
                self.plugins.event(&event, &payload);
            }
            changed |= self.settle_plugins();
        }
        if self.app.overlay == Overlay::Plugin {
            let session = session_facts(&self.app);
            if self.plugins.world().session != session {
                self.show_world();
                self.plugins.draw_card();
                changed |= self.settle_plugins();
            }
        }
        changed
    }

    pub(super) fn on_plugin_msg(&mut self, msg: PluginMsg) -> bool {
        if let PluginMsg::BarOutput { command, text } = msg {
            if let Some(job) = self.bar_jobs.iter_mut().find(|j| j.command == command) {
                job.due = Some(Instant::now() + job.every);
                self.app.bar_outputs.insert(command, text);
            }
            return true;
        }
        if matches!(msg, PluginMsg::Reload) {
            self.load_plugins();
            return true;
        }
        self.show_world();
        match msg {
            PluginMsg::Command { name, arg } => {
                self.plugins.command(&name, &arg);
            }
            PluginMsg::ItemClicked(item) => self.plugins.item_clicked(&item),
            PluginMsg::Card(input) => self.plugins.card_input(input),
            PluginMsg::Reply { id, result } => self.plugins.reply(id, result),
            PluginMsg::BarOutput { .. } | PluginMsg::Reload => {}
        }
        self.settle_plugins()
    }

    /// Does what the plugins want, and takes over what they show.
    pub(super) fn settle_plugins(&mut self) -> bool {
        let effects = self.plugins.take_effects();
        let mut changed = !effects.is_empty();
        for effect in effects {
            self.carry_out(effect);
        }
        if let Some(board) = self.plugins.board() {
            let page = |card: &Option<PluginCard>| {
                let card = card.as_ref()?;
                let tab = card.tabs.iter().position(|tab| tab.selected);
                Some((card.plugin.clone(), card.title.clone(), tab))
            };
            let app = &mut self.app;
            if app.overlay == Overlay::Plugin {
                if page(&board.card) != page(&app.plugins.card) {
                    app.card_scroll = 0;
                    app.overlay_selected = 0;
                }
                let picks = board.card.as_ref().map_or(0, |card| card.picks.len());
                app.overlay_selected = app.overlay_selected.min(picks.saturating_sub(1));
            }
            changed |= board != app.plugins;
            app.plugins = board;
        }
        if self.app.overlay == Overlay::Plugin && self.app.plugins.card.is_none() {
            self.app.close_overlay();
        }
        let mut world = self.plugins.world();
        let asked = std::mem::take(&mut world.harnesses_asked);
        // A card is made again and again, and the bridge may not be able to tell.
        let is_time = world
            .harnesses_sought
            .is_none_or(|at| at.elapsed() > HARNESSES_RETRY);
        let unknown = self.app.configured_harnesses.is_none() && !self.app.drivers_loading;
        if asked && is_time && unknown {
            world.harnesses_sought = Some(Instant::now());
            request_drivers_list(&mut self.app, &self.client, &self.tx, false);
        }
        changed
    }

    fn carry_out(&mut self, effect: Effect) {
        let (app, client, tx) = (&mut self.app, &self.client, &self.tx);
        let reply = |id: u64, result| {
            let msg = PluginMsg::Reply { id, result };
            let _ = tx.send(InternalMsg::Plugin(msg));
        };
        match effect {
            Effect::Toast(text) => app.set_toast(sanitize_terminal_text(&text)),
            Effect::Slash(command) => {
                let _ = tx.send(InternalMsg::RunSlash(command));
            }
            Effect::Compose(text) => app.insert_str(&sanitize_terminal_text(&text)),
            Effect::OpenCard => {
                app.close_overlay();
                app.card_scroll = 0;
                app.overlay_selected = 0;
                app.overlay = Overlay::Plugin;
            }
            Effect::CloseCard if app.overlay == Overlay::Plugin => app.close_overlay(),
            Effect::CloseCard => {}
            Effect::Log { plugin, text } => log(&plugin, &text),
            Effect::Run { id, mut spec } => {
                spec.cwd.get_or_insert_with(|| app.cwd.clone());
                let (tx, cwd) = (tx.clone(), app.cwd.clone());
                tokio::spawn(async move {
                    let result = run_command(spec).await.map(|done| {
                        json!({ "code": done.code, "stdout": done.stdout, "stderr": done.stderr })
                    });
                    let _ = tx.send(InternalMsg::Plugin(PluginMsg::Reply { id, result }));
                    // It may have been `git switch`.
                    read_git_again(cwd, &tx);
                });
            }
            Effect::Call { id, method, params } => {
                if tokio::runtime::Handle::try_current().is_err() {
                    return reply(id, Err("not connected".into()));
                }
                let (client, tx) = (client.clone(), tx.clone());
                tokio::spawn(async move {
                    let result = client.call(&method, Some(params)).await;
                    let _ = tx.send(InternalMsg::Plugin(PluginMsg::Reply { id, result }));
                });
            }
        }
    }

    // ---- What happens at a time ----

    /// When a timer of a plugin goes off, or a command of the bar is to run.
    pub(super) fn next_due(&self) -> Option<Instant> {
        let jobs = self.bar_jobs.iter().filter_map(|job| job.due);
        jobs.chain(self.plugins.next_due()).min()
    }

    pub(super) fn run_due(&mut self) -> bool {
        let now = Instant::now();
        for at in 0..self.bar_jobs.len() {
            if self.bar_jobs[at].due.is_some_and(|due| due <= now) {
                self.bar_jobs[at].due = None;
                self.run_for_bar(self.bar_jobs[at].command.clone());
            }
        }
        if self.plugins.next_due().is_none_or(|due| due > now) {
            return false;
        }
        self.show_world();
        self.plugins.run_timers(now);
        self.settle_plugins()
    }

    /// Lets the commands of the bar run again, as a turn may have changed what they show.
    pub(super) fn refresh_bar_jobs(&mut self) {
        for job in &mut self.bar_jobs {
            job.due = job.due.map(|_| Instant::now());
        }
    }

    /// Looks up the git branches again, as an agent or the user may have gone to another one.
    pub(super) fn refresh_git(&self) {
        let workers = self.app.team.workers.iter().map(|w| w.app.cwd.clone());
        let folders: std::collections::BTreeSet<String> =
            workers.chain([self.app.cwd.clone()]).collect();
        for cwd in folders {
            read_git_again(cwd, &self.tx);
        }
    }

    fn run_for_bar(&self, command: String) {
        let spec = RunSpec {
            argv: vec!["sh".into(), "-c".into(), command.clone()],
            cwd: Some(self.app.cwd.clone()),
            stdin: Some(session_facts(&self.app).to_string()),
            timeout: BAR_COMMAND_TIMEOUT,
        };
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let text = match run_command(spec).await {
                Ok(done) => {
                    if done.code != Some(0) {
                        log("bar", &format!("{command}: {}", done.stderr.trim()));
                    }
                    one_line(&done.stdout)
                }
                Err(e) => {
                    log("bar", &format!("{command}: {e}"));
                    String::new()
                }
            };
            let msg = PluginMsg::BarOutput { command, text };
            let _ = tx.send(InternalMsg::Plugin(msg));
        });
    }

    /// Follows the commands that the settings have for the bar.
    fn sync_bar_jobs(&mut self) {
        let settings = &self.app.settings;
        let entries = settings.bar.iter().chain([&settings.composer_corner]);
        let mut wanted: Vec<(&str, Duration)> = Vec::new();
        for entry in entries.filter(|entry| !entry.run.is_empty()) {
            let every = BarEntry::run_every(entry);
            match wanted.iter_mut().find(|(run, _)| *run == entry.run) {
                Some((_, other)) => *other = every.min(*other),
                None => wanted.push((&entry.run, every)),
            }
        }
        if wanted.is_empty() && self.bar_jobs.is_empty() {
            return;
        }
        let is_wanted = |command: &str| wanted.iter().any(|(run, _)| *run == command);
        self.bar_jobs.retain(|job| is_wanted(&job.command));
        self.app.bar_outputs.retain(|command, _| is_wanted(command));
        for (command, every) in wanted {
            match self.bar_jobs.iter_mut().find(|job| job.command == command) {
                Some(job) if job.every == every => {}
                Some(job) => {
                    job.every = every;
                    job.due = job.due.map(|due| due.min(Instant::now() + every));
                }
                None => self.bar_jobs.push(BarJob {
                    command: command.into(),
                    every,
                    due: Some(Instant::now()),
                }),
            }
        }
    }

    // ---- Changed files ----

    /// Applies what has changed in the user's files. True if the screen may look different.
    pub(super) fn on_config_changed(&mut self) -> bool {
        let stamps = ConfigStamps::now();
        let before = std::mem::replace(&mut self.config_stamps, stamps);
        let mut changed = false;
        let plugins_changed_on_disk = stamps.plugins != before.plugins;
        if stamps.settings != before.settings {
            changed |= self.take_settings(Settings::load());
        }
        // Plugins are unsandboxed Lua; never auto-execute new/edited plugin files on disk
        // silently while an agent may have written them. User-initiated toggles in `/settings`
        // still call `load_plugins()` immediately.
        if plugins_changed_on_disk {
            self.app
                .set_toast("Plugins changed on disk — restart eixo to load them");
            changed = true;
        }
        changed |= self.reload_theme();
        self.sync_bar_jobs();
        changed
    }

    /// Goes on with what the settings file says now, and with what was wrong in it.
    pub(super) fn take_settings(&mut self, read: (Settings, Option<String>)) -> bool {
        let (raw_settings, problem) = read;
        let app = &mut self.app;
        if let Some(problem) = &problem {
            app.set_toast(problem.clone());
        }
        // A file that cannot be read is most likely being written.
        if problem.is_some() && raw_settings == Settings::default() {
            return true;
        }
        // An agent can write that file, so it does not change what agents may do or run.
        let settings = raw_settings.clone().with_permissions_of(&app.settings);
        let restart_only_changed = settings != raw_settings;
        if settings == app.settings {
            if restart_only_changed && problem.is_none() {
                app.set_toast(
                    "Hooks, permissions, plugins and bar commands take effect on restart",
                );
                return true;
            }
            return problem.is_some();
        }
        app.use_settings(settings);
        if let Some(mistake) = look_problem(app).filter(|_| problem.is_none()) {
            app.set_toast(mistake);
        } else if restart_only_changed && problem.is_none() {
            app.set_toast("Hooks, permissions, plugins and bar commands take effect on restart");
        }
        sync_compaction_config(app, &self.client);
        sync_recovery_config(app, &self.client);
        share_look(&mut self.app);
        true
    }

    /// Reads the colors anew, for the executors too. True if they are others now.
    pub(super) fn reload_theme(&mut self) -> bool {
        if !self.app.reload_theme() {
            return false;
        }
        share_look(&mut self.app);
        self.kitty.notify_terminal_resync();
        true
    }
}

fn read_git_again(cwd: String, tx: &mpsc::UnboundedSender<InternalMsg>) {
    let tx = tx.clone();
    tokio::task::spawn_blocking(move || {
        let (branch, worktree) = read_git_info(&cwd);
        let _ = tx.send(InternalMsg::GitInfo {
            cwd,
            branch,
            worktree,
        });
    });
}

/// The first mistake in what the settings say about the bar and the colors.
pub(super) fn look_problem(app: &AppState) -> Option<String> {
    let (_, colors) = Theme::for_settings(&app.settings, None);
    let mut problems = crate::ui::bar::bar_problems(app).into_iter().chain(colors);
    problems
        .next()
        .map(|problem| format!("settings.json: {problem}"))
}

/// Handles a key press while the card of a plugin is open.
pub(super) fn on_card_key(
    ev: KeyEvent,
    app: &mut AppState,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    let Some(card) = &app.plugins.card else {
        return;
    };
    let pressed = Keybindings::format_key(ev);
    let letter = match ev.code {
        KeyCode::Char(c) if (ev.modifiers - KeyModifiers::SHIFT).is_empty() => c.to_string(),
        _ => pressed.clone(),
    };
    // `R` is `r`, unless they do different things.
    let exact = card.actions.iter().position(|a| a.key == letter);
    let action = exact.or_else(|| {
        let is_pressed =
            |key: &str| key.eq_ignore_ascii_case(&letter) || key.eq_ignore_ascii_case(&pressed);
        card.actions.iter().position(|a| is_pressed(&a.key))
    });
    if let Some(at) = action {
        return tell_card(CardInput::Action(at), tx);
    }
    let picks = card.picks.len();
    match ev.code {
        KeyCode::Left | KeyCode::BackTab => tell_card(CardInput::StepTab(-1), tx),
        KeyCode::Right | KeyCode::Tab => tell_card(CardInput::StepTab(1), tx),
        _ if picks == 0 => scroll_card(app, ev.code),
        KeyCode::Up => app.overlay_selected = step_index(app.overlay_selected, picks, -1),
        KeyCode::Down => app.overlay_selected = step_index(app.overlay_selected, picks, 1),
        KeyCode::Enter => tell_card(CardInput::Pick(app.overlay_selected), tx),
        _ => {}
    }
}

pub(super) fn tell_card(input: CardInput, tx: &mpsc::UnboundedSender<InternalMsg>) {
    let _ = tx.send(InternalMsg::Plugin(PluginMsg::Card(input)));
}

// ---- What plugins can look at ----

pub(crate) fn world_of(app: &AppState) -> World {
    let commands = BUILTIN_SLASH_SPECS.iter();
    World {
        session: session_facts(app),
        harnesses: harness_facts(app),
        shortcuts: app.settings.shortcuts.clone(),
        reserved: commands
            .flat_map(|spec| std::iter::once(&spec.name).chain(spec.aliases))
            .copied()
            .collect(),
        ..Default::default()
    }
}

/// What `eixo.session()` returns, and the commands of the bar read.
fn session_facts(app: &AppState) -> Value {
    let live = app.session_state == SessionState::Live;
    let tokens = &app.token_details;
    // Before the first turn is counted, those of the last request are all there is.
    let count = |session: u64, last: Option<u64>| match tokens.session_turns {
        0 => last,
        _ => Some(session),
    };
    let team = app.team.spent();
    let share = |used: u64, window: u64| (used as f64 / window as f64 * 100.0).min(100.0);
    let window = app.context_window.filter(|window| *window > 0);
    let names = [&app.display_name, &app.osc_app, &app.driver];
    let named = |name: &Option<String>| name.clone().filter(|name| !name.is_empty());
    json!({
        "id": live.then_some(&app.session_id),
        "driver": app.driver,
        "harness": harness_short_label(&app.driver),
        "display_name": names.into_iter().find(|name| !name.is_empty()),
        "model": named(&app.model_name).unwrap_or_else(|| app.model.clone()),
        "model_id": app.model,
        "effort": crate::ui::bar::shown_effort(app),
        "speed": app.speed,
        "mode": app.permission_mode().label().to_lowercase(),
        "cwd": app.cwd,
        "branch": app.git_branch,
        "worktree": app.git_worktree,
        "title": app.title,
        "running": app.is_running,
        "turns": app.hidden_earlier_turns + app.turns.len(),
        "context": {
            "used": app.used_tokens,
            "window": window,
            "percent": app.used_tokens.zip(window).map(|(used, window)| share(used, window)),
            "compact_at": app.compact_at_percent(),
        },
        "tokens": {
            "turns": tokens.session_turns,
            "input": count(tokens.session_input_tokens, tokens.input_tokens),
            "cached": count(tokens.session_cached_input_tokens, tokens.cached_input_tokens),
            "output": count(tokens.session_output_tokens, tokens.output_tokens),
            "reasoning": count(tokens.session_reasoning_tokens, tokens.reasoning_output_tokens),
            "priced_turns": tokens.session_priced_turns,
            "cost": tokens.session_cost_usd,
            "saved": tokens.session_cache_savings_usd,
            "fast_premium": tokens.session_speed_premium_usd,
            "cache_percent": tokens.cached_percent(),
            "cache_expires_at": tokens.prompt_cache_expires_at,
        },
        "team": {
            "on": app.team.on,
            "executors": team.executors,
            "input": team.input,
            "cached_percent": team.cached_percent(),
            "output": team.output,
            "cost": team.cost_usd,
        },
    })
}

/// What `eixo.harnesses()` returns.
fn harness_facts(app: &AppState) -> Value {
    let known = app.configured_harnesses.as_deref().unwrap_or_default();
    let list = HARNESS_LIST.iter().map(|(id, _, _)| {
        let mut harness = crate::plugins::about_harness(id);
        let driver = known.iter().find(|driver| driver.kind == *id);
        harness["configured"] = driver.is_some_and(|d| d.configured).into();
        harness["usage"] = driver.is_some_and(|d| d.supports_usage).into();
        harness
    });
    Value::Array(list.collect())
}

// ---- Commands and the log ----

struct Done {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Keeps the start of what comes, and reads the rest so that the command can go on.
async fn read_start(from: Option<impl AsyncRead + Unpin>) -> String {
    let Some(mut from) = from else {
        return String::new();
    };
    let mut start = Vec::new();
    let _ = (&mut from)
        .take(MAX_OUTPUT_BYTES)
        .read_to_end(&mut start)
        .await;
    let _ = tokio::io::copy(&mut from, &mut tokio::io::sink()).await;
    String::from_utf8_lossy(&start).into_owned()
}

async fn run_command(spec: RunSpec) -> Result<Done, String> {
    let stdio = std::process::Stdio::piped;
    let name = &spec.argv[0];
    let mut command = tokio::process::Command::new(name);
    command
        .args(&spec.argv[1..])
        .stdin(stdio())
        .stdout(stdio())
        .stderr(stdio())
        // Of its own, so that what it has started can be ended with it.
        .process_group(0)
        .kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn().map_err(|e| format!("{name}: {e}"))?;
    let mut group = Group(child.id());
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let input = spec.stdin.unwrap_or_default();
    let write = async move {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(input.as_bytes()).await;
        }
    };
    let work = async { tokio::join!(write, read_start(stdout), read_start(stderr), child.wait()) };
    match tokio::time::timeout(spec.timeout, work).await {
        Ok((_, stdout, stderr, status)) => {
            group.0 = None;
            Ok(Done {
                code: status.map_err(|e| e.to_string())?.code(),
                stdout,
                stderr,
            })
        }
        Err(_) => Err(format!("took longer than {:?}", spec.timeout)),
    }
}

/// A command and what it has started. They end with this, unless the command was done before.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            // SAFETY: only sends a signal, to the group that was made for this command.
            unsafe { libc::kill(-(group as i32), libc::SIGKILL) };
        }
    }
}

/// The first line that says something.
fn one_line(output: &str) -> String {
    let clean = sanitize_terminal_text(output);
    let line = clean.lines().map(str::trim).find(|line| !line.is_empty());
    line.unwrap_or_default()
        .chars()
        .take(MAX_BAR_OUTPUT_CHARS)
        .collect()
}

/// Notes what a plugin prints, and what goes wrong with it.
fn log(plugin: &str, text: &str) {
    let path = plugins_log_path();
    let is_full = std::fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES);
    if is_full {
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path);
    if let Ok(mut file) = file {
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        let _ = writeln!(file, "{} {plugin}: {text}", now_secs());
    }
}
