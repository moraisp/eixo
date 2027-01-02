# eixo: guidelines for agents and contributors

How the parts fit together: `docs/architecture.md`.

## Code map
- `src/main.rs`: options, the headless commands, and starting the TUI. `customize.rs` is `eixo customize`: checks and lists what the user can change. `trust.rs` asks before the first start in a project with its own hooks or MCP servers.
- `src/tui/`: the UI loop. `mod.rs` has `struct Ui` with one handler per kind of event; `keys.rs`, `overlay_keys.rs`, `mouse.rs`, `events.rs` (from the bridge) and `internal.rs` (from our own tasks) hold them. `session.rs` and `turns.rs` open sessions and send prompts, `slash.rs` runs commands, `hooks.rs` runs hooks, `permissions.rs` changes modes, `requests.rs` answers approvals, questions and secrets, `rules.rs` has the keys of `/rules`, `plugins.rs` runs plugins, the commands of the bar and the reload of changed files.
- `src/plugins/`: the Lua host, without terminal code and I/O: what plugins want done comes out as `Effect`s. `api.rs` is the table `eixo`, `view.rs` reads cards, `files.rs` finds plugins. `plugins/usage.lua` is compiled in.
- `src/team/`: the team of an orchestrator and its executors, without terminal code: state (`mod.rs`), tools and role text (`tools.rs`), reports, worktrees, the saved team. `src/tui/workers.rs` runs it (each executor is a second `AppState`), `peers.rs` lets executors see and write to each other, `team.rs` is the Team tab and `/team`, `headless.rs` is `-p --team`, `viewer.rs` is `--view`.
- `src/ui/`: drawing only. `timeline.rs`, `composer.rs`, `bar.rs` (bottom bar and corner of the composer), `theme.rs`, `keybindings.rs`, `request_card.rs` (approvals, questions, secrets), `bg_panels.rs`, `modal.rs`, `overlays/` (one file per modal), `text.rs` (make text safe, measure, cut, wrap), `kitty_media.rs`.
- `src/state/`: `app.rs` (`AppState`), `settings.rs`, `history.rs`, `permission.rs` (the five modes), `requests.rs` (what waits for the user), `bar.rs` (the entries of the bar), `plugins.rs` (what plugins show, as data), `watch.rs` (notices changed settings, themes and plugins), `files.rs` (replace a file without losing it).
- `bridge/src/`: the daemon, a flat folder. Keep it flat: hot reload watches only its top level.
  - `daemon.ts`: socket, clients, reload. `bridge.ts`: sessions and the upstream drivers, the primary seam into `vendor/`. `session.ts`: what the bridge knows about one session. `hostLayer.ts`: the services that the upstream drivers expect.
  - `harnessConfig.ts`: turns unified settings into each harness's own configuration. `ruleManager.ts`: reads the rules and decides which ones a session gets. `handoff.ts`: fits a conversation into a harness that does not have it.
  - `customizeSkill.ts`: the skill that comes with eixo, and how Antigravity, OpenCode and Cursor get it.
  - `agentMedia.ts`: small copies of images, audio and video for Antigravity, given to it through the hook. `mediaEngine.ts`: what `show_media` draws for the user.
  - `permissionPolicy.ts`: decides every request. `permissionHook.ts`: the hook of Cursor and agy. `secrets.ts`: runs commands that need a password. `credentials.ts`: sign-ins taken over from other apps.
  - `clientTools.ts`: passes tool calls to the client that offered the tools. `leanHarness.ts`: starts Claude with fewer tools. Neither knows what a team is.
  - `mcpEndpoint.ts`: the MCP server that harnesses call. `subagentTracker.ts`, `commandOutput.ts`: what subagents do and commands print. `backgroundTasks.ts`: the list of `/bg`, `agyCommands.ts`: finds and ends the process of a command that Antigravity runs. `usage.ts`: costs and quotas.
- `scripts/video/`: makes the demonstration video from the release binary, its daemon and harnesses that answer from a script. `story/storyboard.mjs` has the scenes. How: `scripts/video/README.md`.
- `scripts/upstream.sh`: gets, updates and reports the provider layer. `vendor/UPSTREAM` pins its commit; after an `update`, commit that file. `scripts/install.sh`: from a clone, or from nothing (`curl … | bash`), to a running `eixo`.

## Rules that hold everywhere
- **Do not modify `vendor/t3code`.** All use of its runtime stays in `bridge/src/`, mainly in `bridge.ts` and `hostLayer.ts`.
- **Text from outside** goes through `sanitize_terminal_text` before it is shown.
- **User files** are written with `files::write_atomic`.
- **A secret** never goes into a log, the history, a notification or the reload snapshot. How and why: `docs/permissions.md`.
- **A standing note to agents** is a built-in rule in `ruleManager.ts`, never text in front of the first prompt. How and why: `docs/rules.md`.

## Native first
- **Proxy and unify, never reinvent.** If a harness can do something itself (compaction in the background, when idle or at a threshold, hosting MCP servers and deferred tool search, going on after a usage limit, permissions, skills, slash commands, rewind, fork, resume, thread titles), eixo MUST use that and map its unified settings into the harness's own configuration. Never disable, shadow or reimplement it in `src/` or `bridge/`.
- Use a fallback of ours only when the active harness really lacks the capability.
- **Sole exception:** `/team` (`src/team/`, `src/tui/workers.rs`, `src/tui/peers.rs`). How and why: `docs/team.md`.

## Settings and constants
- **Prefer `Settings` over constants.** What a user may want to tune (a threshold, timeout, window size, line limit, memory cap, scroll speed, toast duration) goes into `Settings` in `src/state/settings.rs`.
- **Keep all layers in sync** when you add a setting:
  1. `src/state/settings.rs`: `DEFAULT_*` / `MIN_*` / `MAX_*`, `clamp_*`, the field with `#[serde(default = "...")]`, its value in `Default::default()`, and the clamp in `Settings::normalized()`.
  2. `src/ui/overlays/settings.rs`: a `SettingId`, an entry in `SETTINGS_ITEMS` (key, label, kind, clear description), and its text in `setting_value_display`.
  3. `src/tui/settings_cmd.rs`: stepping and toggling in `adjust_setting_by_id`, and `/settings <key> [value]` in `handle_settings_command`.
- **What decides what agents may do** goes into `Settings::with_permissions_of` and does not apply before the user types `/reload`: an agent can write the settings file.
- **Tests never write the user's real `~/.config/eixo/settings.json`.** `Settings::save` is a no-op in tests, and all data and config paths point to `target/unit-tests/`. Test round trips with `save_to` / `load_from` on a temp path.
- **What stays a private constant:** invariants of protocols and safety, such as the 4096-byte chunks of Kitty, the `0o700` / `0o600` permissions, guards against path traversal, and hard caps on memory and payloads.

## Shortcuts and `/commands`
- **All shortcuts must be tunable.** Never check for a global shortcut directly in `src/tui/`, such as `KeyModifiers::CONTROL` / `ALT` before `match_action`. Declare an `Action` and a `BuiltinShortcutSpec` in `BUILTIN_SHORTCUTS` (`src/ui/keybindings.rs`), map it in `action_from_target_id`, and dispatch through `Keybindings::match_action(ev, &app.settings.shortcuts, &app.plugins.commands)`. A plugin brings the default keys of its commands itself, as `/usage` does with `Ctrl+U`.
- **A built-in command** goes into `BUILTIN_SLASH_SPECS` (`src/tui/slash.rs`), `BINDABLE_SLASH_COMMANDS` and `help_item_shortcut_target` (both `src/ui/overlays/help.rs`). Dispatch and `/help` read the shortcuts through `resolve_shortcut_for_target`, so it can then be rebound in `/settings` → **Shortcuts**, and `/help` shows the keys that apply.
- **`//name` is the harness's own `/name`.** It goes out verbatim, so do not add a command of ours only to pass one on. `harnessCommandText` (`bridge/src/slashRouter.ts`) decides what is a command, and `startTurn` puts nothing in front of one: our notes wait for the next prompt. The popup (`harness_popup_items`) shows the commands that the bridge marks as `offered`: no skills (those are in `/skills` and `/skill:`), and nothing that is of no use here (`NOT_OFFERED`). What is left out still runs when typed.
- **What we do ourselves never goes to the harness**, or it would change the model, the mode or the conversation behind our back. The names and `aliases` in `BUILTIN_SLASH_SPECS` hide the harness's commands (`without_ours`), and `//model` runs our `/model`. If a harness has a command for something of ours under another name, as Claude's `/config` for our `/settings`, make that name an alias.

## Customization
How and why: `docs/customization.md`.
- **Where it is changed**: in the files, or in the tabs Bar, Colors and Plugins of `/settings`. Both `settings_look.rs` belong to these tabs: the one in `src/ui/overlays/` has the rows, the one in `src/tui/` the keys and `/settings <key> <value>`.
- **The default is a customization too**: the bar is drawn only from `settings.bar` (`default_bar` in `src/state/bar.rs`). To show something new there, add an item to `BAR_ITEMS` and `Items::draw` (`src/ui/bar.rs`), and never draw past the entries.
- **No colors outside of roles**: draw with the roles of `Theme`. A new role goes into `THEME_ROLES`, the struct, `role_access!`, `cache_key` and both ways to load a theme (`src/ui/theme.rs`).
- **Quota code belongs into `plugins/usage.lua`**, nowhere else. If it lacks something, extend the plugin API for all plugins.
- **Keep the skill in step**: `skills/customize-eixo/plugins.md` describes all of `src/plugins/api.rs` and `view.rs`, `SKILL.md` the bar, colors, shortcuts and settings that are no plain values, `hooks.md` the values of hooks, `rules-and-skills.md` the files of rules, skills and MCP servers, and `usage.md` what users ask. Tests run their examples (`docs/customization.md`). What `eixo customize list` prints comes from the tables in the code, so do not repeat it in the skill.

## Skills
- `skills/` goes to users: harnesses get it in every session that eixo opens. How: `docs/customization.md`.
- `.agents/skills/` is for work on eixo itself: `update-upstream` moves the provider layer to a newer version.

## Modals
Look, building blocks and a recipe: `docs/modals.md`.
- **Build every modal on `src/ui/modal.rs`**: `render_modal_shell`, `render_modal_search`, `render_modal_empty`, `render_modal_footer_hint` / `render_modal_footer_spans`. The cards of plugins are all drawn by `src/ui/overlays/plugin.rs`.
- **Rows** use `modal_row_chrome` and `render_padded_row`: a rail and `t.surface_alt` for the selected row, never a block of the accent color. Leave out what is the same in each row.
- **Icons of harnesses** only through `render_harness_icon_span`, with `allow_when_overlay: true` and a `redraw_tag` of theme and selection. Without Kitty graphics it draws a glyph, and no Kitty output may be sent.
- **Every size works.** Size with `compact_modal_width`, `compact_modal_height` and `centered_fixed_rect`, cut with `truncate_display`, clamp each hit with `push_clamped_hit`. Test at `160×50` and `40×24`, and with `kitty_enabled` on and off if there are icons.

## Build and test
- After Rust changes: `cargo fmt`, `cargo clippy --all-targets` (it is clean, keep it so), `cargo test` and `cargo build --release` (a running TUI reloads the release binary).
- After bridge changes: `cd bridge && npm run typecheck && node --test test/*.test.ts`. The type check needs `scripts/upstream.sh setup --dev`.
- An import of something new from upstream may need a link in `link` of `scripts/upstream.sh`: `bridge/node_modules` holds only what the bridge imports.
- Test behaviour that depends on answers from the daemon in `src/tui/flow_tests.rs` (a real `Ui` with a scripted daemon) and `bridge/test/bridge.test.ts` (a real bridge with a scripted driver). Neither calls a model.
- **Performance and tokens:** record audits and runs before and after a change in `docs/performance.md`, which also says how to run the benchmarks.

## Live checks
`scripts/e2e.mjs` checks eixo against the real harnesses, each with a daemon and folders of its own. It calls models, so it costs money and quota.
- **When a feature is done**, run the checks that cover it and what it touches, on the harnesses concerned: `node scripts/e2e.mjs --harness claude,codex --only todos,plan_mode`. Build the release binary first: some checks run it.
- **The whole suite** (`--harness all`) runs only when the user asks for it, never as a routine or in CI.
- **`--list` prints all checks**, the feature each one covers, how many turns its lane sends, and what is tested without a model. Keep `scripts/e2e/features.mjs`, where that comes from, in sync.
- **A new feature that depends on a harness gets a check** in `scripts/e2e/checks/`. What needs no model belongs into the unit and flow tests.
- **Turns are what costs.** Add a check to a lane that has a session, and to a prompt that is sent anyway; share the turn through `once`, so that `--only` still brings what a check needs. Give it a session of its own only when the mode, the rules or a compaction would disturb others.
- **A check names the feature that failed and shows what came back.** Only a rate limit is tried again. For Cursor the suite stays below 30 requests a minute by itself (`--rpm`).
- **Default models**, all at effort `low` (others with `--model <harness>=<slug>[:<effort>]`): `cursor` `deepseek-v41-flash-1017`, `antigravity` `gemini-helium`, `codex` `gpt-6-luna`, `claude` `claude-haiku-5-5`. `pi` and `opencode` need `--model`.
