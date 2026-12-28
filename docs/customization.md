# Customization: bottom bar, colors, shortcuts and plugins

What the user can change, how it is built, and why it is built that way. How to *use* it is in
`skills/customize-eixo/`, which is also what the agents read.

## The parts

| What | Where the user sets it | Code |
| --- | --- | --- |
| Bottom bar, corner of the composer | `bar`, `composer_corner`, `bar_separator`, `bar_separator_narrow`, `bar_narrow_below` in `settings.json` | `src/state/bar.rs` (the entries and their text), `src/ui/bar.rs` (the items, layout) |
| Colors | `theme`, `colors` in `settings.json`, own themes in `themes/<name>.json` | `src/ui/theme.rs` |
| Shortcuts | `shortcuts` in `settings.json` | `src/ui/keybindings.rs` |
| Plugins | `plugins/<name>.lua` or `plugins/<name>/init.lua`, options in `plugins` of `settings.json` | `src/plugins/` (Lua, no terminal code), `src/state/plugins.rs` (what they show, as plain data), `src/tui/plugins.rs` (runs them), `src/ui/overlays/plugin.rs` (their cards) |
| Check and list all of it | `eixo customize` | `src/customize.rs` |

All of it is under `~/.config/eixo/`. Look and shortcut changes apply while eixo runs via a watcher on that
folder (`src/state/watch.rs`). `/settings` has a tab for each part.

A changed file does not change what agents may do or run (`Settings::with_permissions_of`): permission
settings, hooks, tools of executors, plugins and their options, and new `run` commands of the bar wait until
the user types `/reload`, or starts eixo anew. An agent can write to `~/.config/eixo/`, and must not be able
to lift its own limits or run commands with it. A reload that nobody typed, because of a new build, keeps
the settings that were in force (`reload_trusts_files`). New plugin files do load then, as at any start.

## The bar is data

`bar` is a list of entries. An entry is text with `{items}` in it. The default bar is such a list too
(`default_bar`), so there is no second way in which the bar is drawn, and whatever the default does
the user can do as well.

The permission mode is not in the default bar but in the lower right corner of the composer.
`composer_corner` is one entry with the same text and items, `{mode}` by default. To have the mode in the
bar, empty it and put `{mode}` into `bar`.

- An entry whose items are all empty is left out, and the space next to an empty item goes with it.
  So one entry can hold `[{model} {effort} {speed}]` without knowing which models have an effort.
- Items keep their own clicks. `click` on an entry replaces them.
- `run` fills `{output}` with the output of a command. That is all most additions need, no plugin.
- A plugin's item has the plugin's name, `{usage}`, or `{usage.part}`. So names never collide, and an
  item of a plugin that is off can be told from a typing mistake.
- Plugins belong to the main session. While an executor is on screen, the bar shows that one's model and
  context, and no items of plugins.

## Colors come in roles

Everything is drawn with the roles of `Theme` (`accent`, `muted`, `red`, …). By default they come from
the terminal, or from the Omarchy theme if there is one. `theme` picks another source and `colors`
replaces single roles, whatever the source. `bg` is unset by default so that the terminal's own
background, transparency and blur stay; code blocks use the roles too (`CODE_ROLES` in `src/ui/markdown.rs`). Once `bg` is set, `fill_background` paints it behind everything.

## Plugins are Lua, inside the process

What was considered:

- **A program per plugin, talking JSON.** Any language, and it cannot hang the interface. But a Node
  process takes about 45 MB per plugin and per open eixo, only to keep a quota on screen.
- **In the bridge daemon.** One process for all, but it does not know the screen, and a plugin's
  mistake would take down every session.
- **Lua in the TUI.** About 100 KB per plugin, no start-up time, and a language that people and models
  know from Neovim, WezTerm and Hyprland. Chosen.

How a plugin is kept from doing harm by accident:

- Each has its own Lua state. An error is shown and the others go on. It is also noted in `plugins.log` in
  the data folder, with what plugins `print`.
- Nothing a plugin calls waits. `eixo.run` and `eixo.call` answer through a callback. `os.execute`,
  `io.popen`, `os.exit` and the standard streams are gone, as they would freeze the interface, end it, or
  write over it.
- A call into Lua that takes longer than `CALL_LIMIT` is stopped, and memory is capped. A plugin that does it
  again and again loses its timers and events, as the interface would do nothing but wait. The clock is
  looked at between Lua instructions, so a single slow library call (a bad pattern) is not stopped.
- What it asks for within a second, and the number of its timers and handlers, are capped.

It is no sandbox against malice: a plugin runs commands as the user, as a hook does, reads the session, and
can answer approvals (`plugins.md` lists it all). So plugins only load from the user's own folder, never from a
project. An agent that writes one asks first in every mode in which it asks to write outside the project.

### No drawing from Lua

A plugin gives us data: what its item says, and a card made of rows, tabs and actions. We lay it out.
So cards look like all other modals, fit a narrow terminal, and drawing never waits for Lua.

`eixo.open` takes a function that returns the card. We call it anew after each call into the plugin (a
click, an answer, a timer), and when the session changes. So a plugin only changes its variables, and
there is no handle to update a card with.

`PluginHost` does no I/O either. Calls into it return `Effect`s (a toast, a command to run, a bridge
call), which `src/tui/plugins.rs` carries out. That is why plugins are tested without a terminal.

## Usage is a plugin

The quota in the bar, `/usage`, `Ctrl+U` and the card are `plugins/usage.lua`, and nothing else in the
code knows about quota. It is compiled in, so a fresh install has it. A plugin of the same name in the
user's folder replaces it, and `eixo customize copy usage` makes that copy.

Token counts and cost of the session are not part of it: the context bar, compaction and the team need
them too. A plugin gets them from `eixo.session()`.

## How the agent knows

`skills/customize-eixo/` teaches it: `SKILL.md` has the bar, colors, shortcuts and settings, and leads to
`plugins.md`, `hooks.md` (multiplexers, with a script for tmux), `rules-and-skills.md` and `usage.md`, which
an agent reads only when it needs them. A harness gets it like any other skill: it knows the
description, and reads the rest when the user asks for something of the kind. Outside of eixo the skill
would only be in the way ("change my status line" means something else there), so nothing is written
into the user's own folders. Each harness gets it in a way of its own (`bridge/src/customizeSkill.ts`):

| Harness | How it gets the skill |
| --- | --- |
| Claude Code | as a plugin of the session, `--plugin-dir` |
| Codex | `skills/extraRoots/set`, for the app-server that all sessions share |
| Antigravity | as a plugin in the profile that eixo keeps for it |
| Pi | `--skill` |
| OpenCode | `OPENCODE_CONFIG_DIR`, mirroring `~/.config/opencode` via symlinks and merging `skills/` with `customize-eixo` (OpenCode 2 replaces `~/.config/opencode` when `OPENCODE_CONFIG_DIR` is set). Goes without if the user has set that variable |
| Cursor | its SDK has no option and reads fixed folders only, so inside eixo's worker `~/.cursor/skills` lists as if the skill were in it. That holds while eixo is somewhere in the home folder: the SDK drops skills from elsewhere |

OpenCode also has `skills.paths`, but what we pass there would replace the paths of the user.
Codex may show its model only the names of the skills, without descriptions (0.180 does), so the name has to say enough.

Where sessions get it one by one (Claude and Pi), `eixo -p` and executors go without, which saves them the
description. `/skills` lists it and switches it off, for Antigravity and OpenCode from the next start of the
daemon.

`eixo customize check` tells the agent whether what it wrote is right, and shows the bar as text. It
starts the plugins, but does not carry out the `Effect`s they want, and runs no commands of the bar.
`eixo customize list` prints every item, color role, shortcut target and setting from the tables in the
code, so the skill does not have to repeat them and go stale. `list skills`, `list rules` and `list mcp` ask the
daemon, as only that one knows how often a skill ran and why a rule does not go out. They leave out what can hold keys.

Tests keep the skill true: `src/customize.rs` runs its examples and fails if `plugins.md` leaves out a function or a
field of the session, `src/tui/hooks.rs` does the same for the values of hooks, and `bridge/test/ruleManager.test.ts`
reads the examples of rules, skills and MCP servers.
