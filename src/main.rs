mod bridge;
mod customize;
mod hot_reload;
#[cfg(test)]
mod perf_bench;
mod plugins;
mod setup;
mod state;
mod team;
mod trust;
mod tui;
mod ui;

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

use bridge::client::{default_socket_path, BridgeClient};
use bridge::protocol::{DaemonInfo, SessionCreateParams};
use ui::text::for_stdout;

#[derive(Debug, Clone)]
pub enum SubagentCliCmd {
    Spawn {
        id: String,
        title: Option<String>,
        model: Option<String>,
        activity: Option<String>,
        prompt: Option<String>,
        command: String,
        session: Option<String>,
    },
    Update {
        id: String,
        status: Option<String>,
        title: Option<String>,
        model: Option<String>,
        activity: Option<String>,
        summary: Option<String>,
        session: Option<String>,
    },
    End {
        id: String,
        status: String,
        summary: Option<String>,
        session: Option<String>,
    },
    List {
        session: Option<String>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct CliOptions {
    pub harness: Option<String>,
    pub acp_agent_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub interaction_mode: Option<String>,
    pub runtime_mode: Option<String>,
    pub prompt: Option<String>,
    pub initial_prompt: Option<String>,
    pub continue_last: bool,
    pub resume_id: Option<Option<String>>,
    pub socket: Option<String>,
    pub daemon_info: bool,
    /// Start with the team on.
    pub team: bool,
    /// Harness, model and effort of its executors in `-p` mode.
    pub executor: Option<String>,
    pub no_hot_reload: bool,
    /// The session to look at without taking part.
    pub view: Option<String>,
    /// Configure integrations for a terminal multiplexer (e.g. `herdr`).
    pub setup: Option<String>,
    /// What follows `customize`.
    pub customize: Option<Vec<String>>,
    pub subagent_cmd: Option<SubagentCliCmd>,
}

pub(crate) fn posix_shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'=' | b'@' | b'+')
        })
    {
        return arg.to_string();
    }
    format!("'{}'", arg.replace('\'', "'\\''"))
}

fn format_subagent_command_argv(argv: &[String]) -> String {
    if argv.len() == 1 {
        argv[0].clone()
    } else {
        argv.iter()
            .map(|a| posix_shell_quote(a))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn parse_subagent_cli(args: &[String]) -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let Some(sub) = args.first().map(|s| s.as_str()) else {
        return Err("Usage: eixo subagent <spawn|update|end|list> [options]".into());
    };
    if matches!(sub, "-h" | "--help") {
        println!(
            "eixo subagent — register/manage external subagents in the active eixo session\n\
             Usage:\n  \
               eixo subagent spawn  --id <id> [--title <t>] [--model <m>] [--activity <a>] [--prompt <p>] [--session <sid>] -- <command...>\n  \
               eixo subagent update --id <id> [--status <running|waiting|completed|failed|cancelled>] [--title <t>] [--model <m>] [--activity <a>] [--summary <s>] [--session <sid>]\n  \
               eixo subagent end    --id <id> [--status <completed|failed|cancelled>] [--summary <s>] [--session <sid>]\n  \
               eixo subagent list   [--session <sid>]"
        );
        std::process::exit(0);
    }
    let mut id: Option<String> = None;
    let mut title: Option<String> = None;
    let mut model: Option<String> = None;
    let mut status: Option<String> = None;
    let mut activity: Option<String> = None;
    let mut prompt: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut session: Option<String> = None;
    let mut cmd_argv: Vec<String> = Vec::new();

    let mut i = 1;
    while i < args.len() {
        let a = args[i].as_str();
        let next_val = |flag: &str, idx: &mut usize| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match a {
            "--id" | "--name" => id = Some(next_val(a, &mut i)?),
            "--title" | "--label" => title = Some(next_val(a, &mut i)?),
            "-m" | "--model" => model = Some(next_val(a, &mut i)?),
            "--status" => status = Some(next_val(a, &mut i)?),
            "--activity" => activity = Some(next_val(a, &mut i)?),
            "--prompt" => prompt = Some(next_val(a, &mut i)?),
            "--summary" => summary = Some(next_val(a, &mut i)?),
            "--session" => session = Some(next_val(a, &mut i)?),
            "--socket" => opts.socket = Some(next_val(a, &mut i)?),
            "--command" => cmd_argv.push(next_val(a, &mut i)?),
            "--" => {
                cmd_argv.extend(args[i + 1..].iter().cloned());
                break;
            }
            other if !other.starts_with('-') && sub == "spawn" => {
                cmd_argv.extend(args[i..].iter().cloned());
                break;
            }
            other => return Err(format!("Unexpected argument for `subagent {sub}`: {other}")),
        }
        i += 1;
    }

    let cmd = match sub {
        "spawn" | "start" => {
            let id = id
                .filter(|s| !s.trim().is_empty())
                .ok_or("subagent spawn requires --id <id>")?;
            let command = format_subagent_command_argv(&cmd_argv);
            if command.trim().is_empty() {
                return Err("subagent spawn requires a command after `--`".into());
            }
            SubagentCliCmd::Spawn {
                id,
                title,
                model,
                activity,
                prompt,
                command,
                session,
            }
        }
        "update" | "status" => {
            let id = id
                .filter(|s| !s.trim().is_empty())
                .ok_or("subagent update requires --id <id>")?;
            SubagentCliCmd::Update {
                id,
                status,
                title,
                model,
                activity,
                summary,
                session,
            }
        }
        "end" | "stop" | "close" => {
            let id = id
                .filter(|s| !s.trim().is_empty())
                .ok_or("subagent end requires --id <id>")?;
            SubagentCliCmd::End {
                id,
                status: status.unwrap_or_else(|| "completed".into()),
                summary,
                session,
            }
        }
        "list" | "ls" => SubagentCliCmd::List { session },
        other => return Err(format!("Unknown subagent subcommand: {other}")),
    };
    opts.subagent_cmd = Some(cmd);
    Ok(opts)
}

const HELP: &str = "\
eixo — a terminal UI for the coding harnesses that you have

Usage: eixo [harness] [options] [prompt]
       eixo -p <prompt> [options]       print the answer and exit
       eixo customize [check | list | copy <plugin>]
                                        check or list what you can change
       eixo subagent <spawn | update | end | list>
                                        show agents of your own in a session

Harness:   agy, claude, codex, cursor, pi, opencode, kiro, muse, fx,
           acp [agent]                    (default: last used, or first installed)
           --<harness>                    the same, anywhere: -c --codex
Model:     -m, --model <name>           a part of the name is enough
           --<name>                     the same: --opus
Effort:    --low, --medium, --high, --xhigh, --max, --effort <level>
Speed:     --fast, --ultrafast
Mode:      --plan, --ask, --edits, --auto, --bypass

Sessions:
  -c, --continue                        the latest session of this folder
      --resume [id]                     that session, or choose one
      --view <id>                       watch a session without taking part

Team:
      --team                            start with the team on
      --executor <harness[/model[:effort]]>
                                        what the executors use, with -p

Other:
  -p, --prompt <prompt>                 run without the terminal UI
      --setup <target>                  set up a multiplexer: herdr
      --socket <path>                   the daemon to use, or to start
      --daemon-info                     what the daemon says about itself
      --no-hot-reload                   do not follow a new build
  -V, --version
  -h, --help

`--` ends the options, also in front of a prompt that starts with the name of
a harness. Inside eixo, /help lists commands and shortcuts.
";

/// Each of them is an option too, with `--` in front.
const HARNESS_NAMES: &[&str] = &[
    "agy",
    "antigravity",
    "claude",
    "codex",
    "cursor",
    "pi",
    "opencode",
    "kiro",
    "muse",
    "fx",
    "acp",
];

fn parse_cli(args: &[String]) -> Result<CliOptions, String> {
    if args.first().map(|s| s.as_str()) == Some("subagent") {
        return parse_subagent_cli(&args[1..]);
    }
    if args.first().map(|s| s.as_str()) == Some("customize") {
        return Ok(CliOptions {
            customize: Some(args[1..].to_vec()),
            ..Default::default()
        });
    }
    let mut args = args.to_vec();
    // `eixo codex` is `eixo --codex`. Only in the first place, so that a prompt can have these words.
    if let Some(first) = args.first_mut() {
        if HARNESS_NAMES.contains(&first.as_str()) {
            first.insert_str(0, "--");
        }
    }
    let mut opts = CliOptions::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        // An option is not a value: `-p --claude hi` would ask another harness about "--claude".
        let value = |what: &str| {
            args.get(i + 1)
                .filter(|v| !v.starts_with('-') || v.contains(char::is_whitespace))
                .cloned()
                .ok_or_else(|| format!("{arg} must be followed by {what}"))
        };
        match arg {
            "--agy" | "--antigravity" => opts.harness = Some("antigravity".into()),
            "--claude" => opts.harness = Some("claudeAgent".into()),
            "--codex" => opts.harness = Some("codex".into()),
            "--cursor" => opts.harness = Some("cursor".into()),
            "--pi" => opts.harness = Some("pi".into()),
            "--opencode" => opts.harness = Some("opencode".into()),
            "--kiro" => opts.harness = Some("kiro".into()),
            "--muse" => opts.harness = Some("muse".into()),
            "--fx" => opts.harness = Some("fx".into()),
            "--acp" => {
                opts.harness = Some("acpRegistry".into());
                if let Some(next) = args.get(i + 1).filter(|s| !s.starts_with('-')) {
                    opts.acp_agent_id = Some(next.clone());
                    i += 1;
                }
            }
            "--low" => opts.effort = Some("low".into()),
            "--medium" => opts.effort = Some("medium".into()),
            "--high" => opts.effort = Some("high".into()),
            "--xhigh" => opts.effort = Some("xhigh".into()),
            "--max" => opts.effort = Some("max".into()),
            "--effort" => {
                opts.effort = Some(value("low, medium, high, xhigh or max")?);
                i += 1;
            }
            "--fast" => opts.speed = Some("fast".into()),
            "--ultrafast" => opts.speed = Some("ultrafast".into()),
            "--plan" => opts.interaction_mode = Some("plan".into()),
            "--ask" | "--supervised" => opts.runtime_mode = Some("approval-required".into()),
            "--edits" => opts.runtime_mode = Some("auto-accept-edits".into()),
            "--auto" => opts.runtime_mode = Some("auto".into()),
            "--bypass" | "--full" => opts.runtime_mode = Some("full-access".into()),
            "-c" | "--continue" => opts.continue_last = true,
            "--resume" => {
                if let Some(next) = args.get(i + 1).filter(|s| !s.starts_with('-')) {
                    opts.resume_id = Some(Some(next.clone()));
                    i += 1;
                } else {
                    opts.resume_id = Some(None);
                }
            }
            "-p" | "--prompt" => {
                opts.prompt = Some(value("the prompt")?);
                i += 1;
            }
            "-m" | "--model" => {
                let name = value("a model")?;
                let (model, effort) = team::tools::split_effort(&name);
                opts.effort = effort.or(opts.effort);
                opts.model = Some(model.to_string());
                i += 1;
            }
            "--socket" => {
                opts.socket = Some(value("a path")?);
                i += 1;
            }
            "--view" => {
                let next = value("a session ID")?;
                // It is also the name of a file.
                let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
                if next.is_empty() || !next.chars().all(valid) {
                    return Err(format!("not a session ID: {next}"));
                }
                opts.view = Some(next);
                i += 1;
            }
            "--team" => opts.team = true,
            "--executor" => {
                opts.executor = Some(value("harness[/model[:effort]]")?);
                opts.team = true;
                i += 1;
            }
            "--daemon-info" => opts.daemon_info = true,
            "--no-hot-reload" => opts.no_hot_reload = true,
            "--setup" => {
                let next = args
                    .get(i + 1)
                    .filter(|s| !s.starts_with('-') && !s.trim().is_empty())
                    .ok_or_else(|| {
                        format!(
                            "--setup requires a target (supported: {})",
                            setup::supported_targets_list()
                        )
                    })?;
                opts.setup = Some(next.trim().to_string());
                i += 1;
            }
            other if other.starts_with("--setup=") => {
                let val = other["--setup=".len()..].trim();
                if val.is_empty() {
                    return Err(format!(
                        "--setup requires a target (supported: {})",
                        setup::supported_targets_list()
                    ));
                }
                opts.setup = Some(val.to_string());
            }
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("eixo {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--" => {
                let rest = args[i + 1..].join(" ");
                if !rest.trim().is_empty() {
                    match &mut opts.initial_prompt {
                        Some(existing) => {
                            existing.push(' ');
                            existing.push_str(&rest);
                        }
                        None => opts.initial_prompt = Some(rest),
                    }
                }
                break;
            }
            other if other.starts_with("--") && other.len() > 2 => {
                // Fuzzy model flag, e.g. --neon, --opus, --composer.
                opts.model = Some(other[2..].to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("Unexpected argument: {other}"));
            }
            other => match &mut opts.initial_prompt {
                Some(existing) => {
                    existing.push(' ');
                    existing.push_str(other);
                }
                None => opts.initial_prompt = Some(other.to_string()),
            },
        }
        i += 1;
    }
    if opts.setup.is_some()
        && (opts.harness.is_some()
            || opts.model.is_some()
            || opts.effort.is_some()
            || opts.speed.is_some()
            || opts.interaction_mode.is_some()
            || opts.runtime_mode.is_some()
            || opts.prompt.is_some()
            || opts.initial_prompt.is_some()
            || opts.continue_last
            || opts.resume_id.is_some()
            || opts.daemon_info
            || opts.team
            || opts.executor.is_some()
            || opts.view.is_some())
    {
        return Err("Cannot combine --setup with session options".into());
    }
    if opts.executor.is_some() && opts.prompt.is_none() {
        return Err("--executor needs -p. In the terminal, use the Team tab of /model".into());
    }
    if opts.prompt.is_some() && opts.initial_prompt.is_some() {
        return Err(
            "Cannot combine -p/--prompt (headless) with a positional interactive prompt".into(),
        );
    }
    if opts.view.is_some()
        && (opts.continue_last
            || opts.resume_id.is_some()
            || opts.prompt.is_some()
            || opts.initial_prompt.is_some()
            || opts.team)
    {
        return Err("--view cannot be combined with --resume, -c, -p, --team, or a prompt".into());
    }
    Ok(opts)
}

async fn run_headless_print(client: &BridgeClient, opts: &CliOptions) -> Result<(), String> {
    let cwd = std::env::current_dir()
        .map_err(|e| e.to_string())?
        .to_string_lossy()
        .to_string();
    let resumed_entry = tui::resumed_for_prompt(opts, &cwd)?;
    run_headless_print_with_resumed(client, opts, cwd, resumed_entry).await
}

pub(crate) async fn run_headless_print_with_resumed(
    client: &BridgeClient,
    opts: &CliOptions,
    cwd: String,
    resumed_entry: Option<state::history::SessionIndexEntry>,
) -> Result<(), String> {
    let explicit_mode = tui::explicit_cli_mode(opts);
    let daemon_info = client.call("daemon.info", None).await.ok();
    let supports_expected_mode =
        tui::check_daemon_supports_expected_mode(daemon_info.as_ref(), explicit_mode)?;

    let driver = opts
        .harness
        .clone()
        .or_else(|| resumed_entry.as_ref().map(|e| e.harness.clone()))
        .unwrap_or_else(tui::default_driver);
    let mut events = client.events();

    let (settings, _) = state::settings::Settings::load();
    let compaction_cfg = settings.compaction_for(&driver);
    let (init_model, init_effort, init_speed, init_orchestrator) =
        tui::resolve_startup_model_selection(opts, resumed_entry.as_ref(), &settings, &driver);
    let handoff_context = resumed_entry
        .as_ref()
        .and_then(|e| tui::transcript_handoff(&e.session_id, &settings));
    let resumed = resumed_entry.as_ref();
    let (interaction_mode, runtime_mode) = tui::modes_to_start_in(opts, resumed, &settings);
    let params = SessionCreateParams {
        session_id: resumed.map(|e| e.session_id.clone()),
        driver,
        cwd,
        model: init_model,
        effort: init_effort,
        speed: init_speed,
        orchestrator: init_orchestrator,
        interaction_mode: Some(interaction_mode),
        runtime_mode: Some(runtime_mode),
        native_thread_id: resumed.and_then(|e| e.native_thread_id.clone()),
        acp_agent_id: opts
            .acp_agent_id
            .clone()
            .or_else(|| resumed.and_then(|e| e.acp_agent_id.clone())),
        handoff_context,
        title: resumed.map(|e| e.title.clone()),
        background_compaction_enabled: Some(compaction_cfg.background_compaction),
        auto_compact_percent: compaction_cfg.auto_compact_percent,
        headless: Some(true),
        media_enabled: Some(false),
        ..Default::default()
    };
    if settings.permission_bypass_all {
        let bypass = serde_json::json!({ "restoreBypassAll": true });
        let _ = client.call("permissions.set", Some(bypass)).await;
    }
    let (session, _attached) =
        tui::attach_or_create_session_for_headless(client, params, explicit_mode).await?;

    let could_be: Vec<_> = session.ambiguous_models.iter().map(|m| &*m.slug).collect();
    let started = if could_be.is_empty() {
        let prompt = opts.prompt.clone().unwrap_or_default();
        let expected_mode = explicit_mode.unwrap_or_else(|| tui::effective_session_mode(&session));
        let mut turn = serde_json::json!({ "sessionId": session.session_id, "text": prompt });
        if supports_expected_mode {
            turn["expectedMode"] =
                serde_json::Value::String(tui::permission_mode_wire_name(expected_mode).into());
        }
        client.call("turn.start", Some(turn)).await
    } else {
        Err(format!("the model could be {}", could_be.join(", ")))
    };
    if let Err(e) = started {
        let _ = client
            .call(
                "session.close",
                Some(serde_json::json!({ "sessionId": session.session_id })),
            )
            .await;
        return Err(e);
    }

    let mut printed_any = false;
    let mut last_final_text = String::new();
    let mut stdout = io::stdout();
    let to_terminal = stdout.is_terminal();
    let exit_err: Option<String> = loop {
        let Some(ev) = events.recv().await else {
            break Some("the bridge event stream ended".into());
        };
        if ev.event == "bridge.disconnected" {
            break Some("lost the connection to the bridge daemon".into());
        }
        if ev.session_id.as_deref() != Some(session.session_id.as_str()) {
            continue;
        }
        match ev.event.as_str() {
            "assistant.delta" => {
                let chunk = ev
                    .payload
                    .get("delta")
                    .or_else(|| ev.payload.get("text"))
                    .and_then(|v| v.as_str());
                if let Some(chunk) = chunk {
                    if !chunk.is_empty() {
                        let _ = stdout.write_all(for_stdout(chunk, to_terminal).as_bytes());
                        let _ = stdout.flush();
                        printed_any = true;
                    }
                }
            }
            "assistant.completed" => {
                if let Some(delta) = ev.payload.get("delta").and_then(|v| v.as_str()) {
                    if !delta.is_empty() {
                        let _ = stdout.write_all(for_stdout(delta, to_terminal).as_bytes());
                        let _ = stdout.flush();
                        printed_any = true;
                    }
                }
                if let Some(text) = ev.payload.get("text").and_then(|v| v.as_str()) {
                    last_final_text = text.to_string();
                }
            }
            "runtime_request.updated" if ev.payload["request"]["status"] == "pending" => {
                let is_question = ev.payload["request"]["kind"] == "user_input";
                break Some(tui::unanswerable(is_question));
            }
            "session.error" => {
                let msg = ev
                    .payload
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("session error");
                break Some(msg.to_string());
            }
            "turn.completed" => {
                let status = ev
                    .payload
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("failed");
                if status == "completed" {
                    break None;
                }
                let msg = ev
                    .payload
                    .get("failure")
                    .and_then(|v| v.get("message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(status);
                break Some(msg.to_string());
            }
            _ => {}
        }
    };

    if !printed_any && !last_final_text.is_empty() {
        let _ = stdout.write_all(for_stdout(&last_final_text, to_terminal).as_bytes());
        printed_any = true;
    }
    if exit_err.is_none() || printed_any {
        let _ = stdout.write_all(b"\n");
        let _ = stdout.flush();
    }

    let _ = client
        .call(
            "session.close",
            Some(serde_json::json!({ "sessionId": session.session_id })),
        )
        .await;

    if let Some(err) = exit_err {
        return Err(err);
    }
    Ok(())
}

fn main() {
    // Capture and immediately remove sensitive/transient env vars while strictly single-threaded.
    let osc7577_token = std::env::var("OSC7577_TOKEN").ok();
    std::env::remove_var("OSC7577_TOKEN");
    let reload_state_path = std::env::var_os(hot_reload::RELOAD_STATE_ENV).map(PathBuf::from);
    std::env::remove_var(hot_reload::RELOAD_STATE_ENV);

    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_cli(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    if let Some(ref args) = opts.customize {
        std::process::exit(customize::run(args));
    }

    if let Some(ref target) = opts.setup {
        match setup::run(target) {
            Ok(report) => {
                print!("{report}");
                return;
            }
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let exit_action = rt.block_on(async_main(opts, osc7577_token, reload_state_path));
    // What still runs, such as a clipboard that does not answer, must not keep the terminal.
    rt.shutdown_timeout(std::time::Duration::from_millis(500));

    match exit_action {
        tui::TuiExit::HotReload(plan) => {
            #[cfg(unix)]
            if let Err(e) = hot_reload::exec_self(
                &plan.exe_path,
                &plan.snapshot_path,
                plan.socket.as_deref(),
                plan.no_hot_reload,
                plan.osc7577_token.as_deref(),
            ) {
                let _ = std::fs::remove_file(&plan.snapshot_path);
                let _ = std::io::Write::write_all(
                    &mut std::io::stdout(),
                    b"\x1b]7501;state=clear\x1b\\\x1b]9;4;0\x07\x1b]0;\x07",
                );
                eprintln!("error: hot-reload failed: {e}");
                std::process::exit(1);
            }
        }
        tui::TuiExit::Quit {
            resume_hint,
            signal,
        } => {
            if let Some(hint) = resume_hint {
                println!("{hint}");
            }
            #[cfg(unix)]
            if let Some(sig) = signal {
                // Re-raise SIGTERM / SIGHUP with default disposition after flushing state
                // so multiplexers like herdr-core observe authentic signal death (no exit
                // code) and keep the OSC 7577 resume command intact for recovery.
                unsafe {
                    libc::signal(sig, libc::SIG_DFL);
                    libc::raise(sig);
                }
            }
            #[cfg(not(unix))]
            let _ = signal;
        }
    }
}

async fn run_subagent_cli(client: &BridgeClient, cmd: &SubagentCliCmd) -> Result<(), String> {
    let resolve_session = |explicit: &Option<String>| -> (Option<String>, Option<String>) {
        if let Some(s) = explicit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return (
                Some(s.strip_prefix("thread:").unwrap_or(s).to_string()),
                None,
            );
        }
        if let Ok(s) = std::env::var("EIXO_SESSION_ID") {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return (Some(trimmed.to_string()), None);
            }
        }
        if let Ok(s) = std::env::var("EIXO_TEAM_LEAD_SESSION") {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return (Some(trimmed.to_string()), None);
            }
        }
        if let Ok(t) = std::env::var("T3CODE_THREAD_ID") {
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                return (None, Some(trimmed.to_string()));
            }
        }
        (None, None)
    };

    let (method, payload) = match cmd {
        SubagentCliCmd::Spawn {
            id,
            title,
            model,
            activity,
            prompt,
            command,
            session,
        } => {
            let (sid, tid) = resolve_session(session);
            let mut obj = serde_json::json!({
                "subagentId": id,
                "status": "running",
                "command": command,
            });
            if let Some(s) = sid {
                obj["sessionId"] = serde_json::Value::String(s);
            }
            if let Some(t) = tid {
                obj["threadId"] = serde_json::Value::String(t);
            }
            if let Some(v) = title {
                obj["title"] = serde_json::Value::String(v.clone());
            }
            if let Some(v) = model {
                obj["model"] = serde_json::Value::String(v.clone());
            }
            if let Some(v) = activity {
                obj["activity"] = serde_json::Value::String(v.clone());
            }
            if let Some(v) = prompt {
                obj["prompt"] = serde_json::Value::String(v.clone());
            }
            ("subagent.external.upsert", obj)
        }
        SubagentCliCmd::Update {
            id,
            status,
            title,
            model,
            activity,
            summary,
            session,
        } => {
            let (sid, tid) = resolve_session(session);
            let mut obj = serde_json::json!({ "subagentId": id });
            if let Some(s) = sid {
                obj["sessionId"] = serde_json::Value::String(s);
            }
            if let Some(t) = tid {
                obj["threadId"] = serde_json::Value::String(t);
            }
            if let Some(v) = status {
                obj["status"] = serde_json::Value::String(v.clone());
            }
            if let Some(v) = title {
                obj["title"] = serde_json::Value::String(v.clone());
            }
            if let Some(v) = model {
                obj["model"] = serde_json::Value::String(v.clone());
            }
            if let Some(v) = activity {
                obj["activity"] = serde_json::Value::String(v.clone());
            }
            if let Some(v) = summary {
                obj["summary"] = serde_json::Value::String(v.clone());
            }
            ("subagent.external.upsert", obj)
        }
        SubagentCliCmd::End {
            id,
            status,
            summary,
            session,
        } => {
            let (sid, tid) = resolve_session(session);
            let mut obj = serde_json::json!({
                "subagentId": id,
                "status": status,
            });
            if let Some(s) = sid {
                obj["sessionId"] = serde_json::Value::String(s);
            }
            if let Some(t) = tid {
                obj["threadId"] = serde_json::Value::String(t);
            }
            if let Some(v) = summary {
                obj["summary"] = serde_json::Value::String(v.clone());
            }
            ("subagent.external.stop", obj)
        }
        SubagentCliCmd::List { session } => {
            let (sid, tid) = resolve_session(session);
            let mut obj = serde_json::json!({});
            if let Some(s) = sid {
                obj["sessionId"] = serde_json::Value::String(s);
            }
            if let Some(t) = tid {
                obj["threadId"] = serde_json::Value::String(t);
            }
            ("subagent.external.list", obj)
        }
    };

    let val = client.call(method, Some(payload)).await?;
    let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
    let out = serde_json::to_string(&val).map_err(|e| e.to_string())?;
    println!("{out}");
    if !ok {
        let err = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("subagent RPC failed");
        return Err(err.to_string());
    }
    Ok(())
}

async fn async_main(
    opts: CliOptions,
    osc7577_token: Option<String>,
    reload_state_path: Option<PathBuf>,
) -> tui::TuiExit {
    let socket_path = opts
        .socket
        .as_deref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(default_socket_path);
    let client = BridgeClient::new(socket_path);

    if let Some(ref sub_cmd) = opts.subagent_cmd {
        if let Err(e) = client.connect_or_spawn().await {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        if let Err(e) = run_subagent_cli(&client, sub_cmd).await {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return tui::TuiExit::Quit {
            resume_hint: None,
            signal: None,
        };
    }

    if opts.daemon_info || opts.prompt.is_some() {
        if let Err(e) = client.connect_or_spawn().await {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        if opts.daemon_info {
            match client.call("daemon.info", None).await {
                Ok(val) => {
                    let info: DaemonInfo = match serde_json::from_value(val) {
                        Ok(i) => i,
                        Err(e) => {
                            eprintln!("error: decode daemon.info: {e}");
                            std::process::exit(1);
                        }
                    };
                    match serde_json::to_string_pretty(&info) {
                        Ok(s) => println!("{s}"),
                        Err(e) => {
                            eprintln!("error: encode daemon.info: {e}");
                            std::process::exit(1);
                        }
                    }
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
            return tui::TuiExit::Quit {
                resume_hint: None,
                signal: None,
            };
        }
        let result = if tui::prompt_is_for_team(&opts) {
            tui::run_team_prompt(&client, &opts).await
        } else {
            run_headless_print(&client, &opts).await
        };
        if let Err(e) = result {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        return tui::TuiExit::Quit {
            resume_hint: None,
            signal: None,
        };
    }

    // A reload goes on with a session, and `--view` only looks at one.
    if reload_state_path.is_none() && opts.view.is_none() && !trust::ask_if_needed() {
        std::process::exit(1);
    }

    match tui::run_tui(client, opts, osc7577_token, reload_state_path).await {
        Ok(exit) => exit,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_harness_model_and_traits() {
        let args: Vec<String> = ["--agy", "--neon", "--high", "-p", "say ok"]
            .into_iter()
            .map(String::from)
            .collect();
        let o = parse_cli(&args).unwrap();
        assert_eq!(o.harness.as_deref(), Some("antigravity"));
        assert_eq!(o.model.as_deref(), Some("neon"));
        assert_eq!(o.effort.as_deref(), Some("high"));
        assert_eq!(o.prompt.as_deref(), Some("say ok"));
    }

    #[test]
    fn the_first_word_can_name_the_harness() {
        let parse = |args: &[&str]| {
            parse_cli(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>()).unwrap()
        };
        for name in HARNESS_NAMES {
            let word = parse(&[name]);
            assert!(word.harness.is_some() && word.initial_prompt.is_none());
            assert_eq!(word.harness, parse(&[&format!("--{name}")]).harness);
        }
        let opts = parse(&["agy", "--low", "ask claude"]);
        assert_eq!(opts.harness.as_deref(), Some("antigravity"));
        assert_eq!(opts.initial_prompt.as_deref(), Some("ask claude"));
        assert_eq!(
            parse(&["acp", "goose"]).acp_agent_id.as_deref(),
            Some("goose")
        );

        for prompt in [
            &["ask", "claude"][..],
            &["--", "claude"],
            &["claude is slow"],
        ] {
            let opts = parse(prompt);
            assert!(opts.harness.is_none() && opts.initial_prompt.is_some());
        }
    }

    #[test]
    fn parses_team_options() {
        let parse =
            |args: &[&str]| parse_cli(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        let opts = parse(&["-p", "go", "--executor", "codex/gpt-6-luna:low"]).unwrap();
        assert!(opts.team);
        assert_eq!(opts.executor.as_deref(), Some("codex/gpt-6-luna:low"));
        assert!(parse(&["--team"]).unwrap().team);
        assert!(parse(&["--executor", "codex"]).is_err(), "only with -p");
    }

    #[test]
    fn parses_setup_flag_forms_and_rejects_session_conflicts() {
        let parse =
            |args: &[&str]| parse_cli(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());

        let eq = parse(&["--setup=herdr"]).unwrap();
        assert_eq!(eq.setup.as_deref(), Some("herdr"));
        assert_eq!(eq.model, None, "must not fall through to fuzzy model flag");

        let sp = parse(&["--setup", "herdr"]).unwrap();
        assert_eq!(sp.setup.as_deref(), Some("herdr"));

        assert!(parse(&["--setup="]).is_err());
        assert!(parse(&["--setup"]).is_err());
        assert!(parse(&["--setup", "--claude"]).is_err());
        assert!(parse(&["--setup=herdr", "--claude"]).is_err());
        assert!(parse(&["--setup=herdr", "hello"]).is_err());
        assert!(parse(&["--setup=herdr", "-p", "hi"]).is_err());
    }

    #[test]
    fn parses_claude_opus_fast() {
        let args: Vec<String> = ["--claude", "--opus", "--fast"]
            .into_iter()
            .map(String::from)
            .collect();
        let o = parse_cli(&args).unwrap();
        assert_eq!(o.harness.as_deref(), Some("claudeAgent"));
        assert_eq!(o.model.as_deref(), Some("opus"));
        assert_eq!(o.speed.as_deref(), Some("fast"));
        assert!(!o.no_hot_reload);

        let no_hr: Vec<String> = ["--no-hot-reload"].into_iter().map(String::from).collect();
        assert!(parse_cli(&no_hr).unwrap().no_hot_reload);
    }

    #[test]
    fn parses_positional_interactive_initial_prompt() {
        let args: Vec<String> = [
            "--cursor",
            "-m",
            "deepseek-v41-flash-1017-max",
            "Implement the remediation plan",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let o = parse_cli(&args).unwrap();
        assert_eq!(o.harness.as_deref(), Some("cursor"));
        assert_eq!(o.model.as_deref(), Some("deepseek-v41-flash-1017-max"));
        assert_eq!(o.prompt, None);
        assert_eq!(
            o.initial_prompt.as_deref(),
            Some("Implement the remediation plan")
        );

        let with_sep: Vec<String> = ["--agy", "--", "--literal-dash", "prompt"]
            .into_iter()
            .map(String::from)
            .collect();
        let o2 = parse_cli(&with_sep).unwrap();
        assert_eq!(o2.initial_prompt.as_deref(), Some("--literal-dash prompt"));

        let conflict: Vec<String> = ["-p", "headless", "positional"]
            .into_iter()
            .map(String::from)
            .collect();
        assert!(parse_cli(&conflict).is_err());
    }

    #[test]
    fn an_option_is_not_the_value_of_another() {
        let parse =
            |args: &[&str]| parse_cli(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        assert!(parse(&["-p", "--claude"]).is_err());
        assert!(parse(&["-m", "--low", "hi"]).is_err());
        assert!(parse(&["--effort"]).is_err());
        let opts = parse(&["--effort", "low", "hi"]).unwrap();
        assert_eq!(opts.effort.as_deref(), Some("low"));
        assert_eq!(opts.initial_prompt.as_deref(), Some("hi"));
        let opts = parse(&["-m", "gpt-6-luna:low"]).unwrap();
        assert_eq!(
            (opts.model.as_deref(), opts.effort.as_deref()),
            (Some("gpt-6-luna"), Some("low"))
        );
        let opts = parse(&["-p", "- one\n- two"]).unwrap();
        assert_eq!(opts.prompt.as_deref(), Some("- one\n- two"));
    }

    #[test]
    fn parses_subagent_cli_subcommands() {
        let spawn_args: Vec<String> = [
            "subagent",
            "spawn",
            "--id",
            "exec-1",
            "--title",
            "Implement plan",
            "--model",
            "deepseek-v41-flash-1017-max",
            "--",
            "eixo",
            "--cursor",
            "-m",
            "deepseek-v41-flash-1017-max",
            "Fix bug in handler.py",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let o = parse_cli(&spawn_args).unwrap();
        match o.subagent_cmd.unwrap() {
            SubagentCliCmd::Spawn {
                id,
                title,
                model,
                command,
                ..
            } => {
                assert_eq!(id, "exec-1");
                assert_eq!(title.as_deref(), Some("Implement plan"));
                assert_eq!(model.as_deref(), Some("deepseek-v41-flash-1017-max"));
                assert_eq!(
                    command,
                    "eixo --cursor -m deepseek-v41-flash-1017-max 'Fix bug in handler.py'"
                );
            }
            other => panic!("unexpected cmd: {other:?}"),
        }

        let end_args: Vec<String> = [
            "subagent",
            "end",
            "--id",
            "exec-1",
            "--summary",
            "all green",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let o2 = parse_cli(&end_args).unwrap();
        match o2.subagent_cmd.unwrap() {
            SubagentCliCmd::End {
                id,
                status,
                summary,
                ..
            } => {
                assert_eq!(id, "exec-1");
                assert_eq!(status, "completed");
                assert_eq!(summary.as_deref(), Some("all green"));
            }
            other => panic!("unexpected cmd: {other:?}"),
        }
    }
}
