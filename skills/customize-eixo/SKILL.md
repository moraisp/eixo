---
name: customize-eixo
description: Customize eixo, the terminal UI this conversation runs in. Use it whenever the user wants to change its bottom bar or status line (show, move or hide the model, mode, branch, context, cost, quota, a clock, the output of a command), its colors or theme, keyboard shortcuts, plugins, own /commands and cards, rules for agents, or any other setting (default model and mode, compaction, teams, hooks, images, scrolling, titles).
---

# Customize eixo

Everything is in files under `~/.config/eixo/` (macOS: `~/Library/Application Support/eixo/`).
`eixo customize list` prints the real paths. The look, shortcuts and most settings change at once in every open eixo.
Plugins (files and options), `run` commands of the bar, hooks and what decides what agents may do count from the
next start of eixo, because agents can write these files.

- `settings.json`: bar, colors, shortcuts, options of plugins, and all other settings
- `themes/<name>.json`: own themes
- `plugins/<name>.lua`: plugins
- `rules/<id>.md`: standing instructions for agents. They count from the next `/new`

## How to go about it

1. `eixo customize list <part>` shows what there is and what it is set to. The parts are `items` (of the bar),
   `colors`, `themes`, `shortcuts` (targets with their keys), `plugins` and `settings` (all the others). Without a
   part it prints everything, which is long.
2. Read `settings.json` and change only the keys you need. Keep all others. It is plain JSON without comments. If
   it is not there, create it with just your keys; what is missing has its default. eixo writes only what differs, too.
   The folder is outside of the project, so a sandbox may refuse the write or call it read-only. Then run the same
   write again with a request for approval (escalated permissions). Do not give up, and do not write elsewhere.
3. `eixo customize check` names what is wrong, one problem per line (exit code 1), and prints the bar as text,
   wide and narrow. Fix all problems that you caused.
4. Tell the user what changed, in one or two sentences, and to start eixo anew if it waits for that.

Do not touch these unless the user asks for exactly that: `default_permission_mode`, `permission_bypass_all`,
`bypass_safety_prompts`, `mode_switch_debounce_ms`, `request_card_click_guard_ms`, `secret_hook`,
`secret_hook_timeout_secs`, `open_hook`, `open_hook_timeout_ms`, `open_fallback`, `background_task_hook`,
`background_task_hook_auto`, `subagent_hook`, `subagent_hook_auto`, `team_worker_tools`,
`team_worker_skills`, `team_worker_mcp`, `auto_dedup_skills`. They decide what agents may do or run. The user can
change them at once in `/settings`.

## The bottom bar

`bar` is a list of entries from left to right. This is the default. If the file has no `bar`, start from it, as
your list replaces all of it:

```json
{
  "bar": [
    "{team} {harness} {:orange}[{model} {effort} {speed}]",
    { "text": "{executors}", "separator": " " },
    "{folder} {worktree} {branch}",
    "{context}",
    "{usage}",
    "{fill}",
    { "text": "[?]", "click": "help" }
  ],
  "composer_corner": "{mode}",
  "bar_separator": "  │  ",
  "bar_separator_narrow": " · ",
  "bar_narrow_below": 78
}
```

The permission mode is not in the bar by default. It is in `composer_corner`, the lower right corner of the input
box, which is one entry like those of the bar (`""` for nothing).

`bar_separator` goes between two entries. On a terminal with fewer columns than `bar_narrow_below` the items take their
short form, with `bar_separator_narrow` between the entries.

An entry is text with items in it:

- `{model}` is an item, `{model:green bold}` the item in another style, `{:orange}` the style of the text from
  there on. `{{` and `}}` are plain braces.
- An entry whose items are all empty is left out, and so is the space next to an empty item.
- `{key.model}` shows the keys of a shortcut target, `{key./compact}` those of a command. A click runs it.
- `{fill}` as an entry of its own pushes the rest to the right, `{newline}` starts a new row. Entries that do not
  fit go to the next row by themselves.
- A plugin's item has the name of the plugin: `{usage}`, or `{usage.part}`.

An entry can be an object with these keys. It needs `text` or `run`:

| Key | Meaning |
| --- | --- |
| `text` | as above; with `run` it is `{output}` if left out |
| `run` | shell command whose first line of output is `{output}`. Runs in the session's folder, gets facts of the session as JSON on stdin (`eixo.session()` in [plugins.md](plugins.md)), and has 10 seconds. No output hides the entry |
| `every` | seconds between two runs (60). It also runs again after each turn |
| `color` | style of the whole entry |
| `click` | a shortcut target such as `model`, or a command such as `/usage` |
| `separator` | goes before this entry in place of `bar_separator` |
| `min_width` | columns that the terminal needs for the entry to show |

A style is a few words: a color role (`accent`, `muted`, `red`, …), `#rrggbb`, `#rgb`, a number of the terminal's
palette (0 to 255) or `default`, and `bold`, `italic`, `underline`, `dim`. `plain` takes those four away, and `on` comes before a
background: `"#ffffff on red bold"`.

### Typical wishes

**Move the permission mode to the end of the bar.** It takes both keys: empty the corner, or the mode shows twice,
and add `{mode}` as the last entry of `bar`:

```json
{
  "composer_corner": "",
  "bar": [
    "{team} {harness} {:orange}[{model} {effort} {speed}]",
    { "text": "{executors}", "separator": " " },
    "{folder} {worktree} {branch}",
    "{context}",
    "{usage}",
    "{fill}",
    { "text": "[?]", "click": "help" },
    "{mode}"
  ]
}
```

If the user has a `bar` of their own, keep its entries and append `"{mode}"` to them; `"composer_corner": ""` is needed
all the same. Put `"{fill}"` before the mode to have it at the right edge.

**Changed files, cost, and a second row with shortcuts and a clock at the right:**

```json
{
  "bar": [
    "{harness} {model:accent bold} {effort}",
    "{folder} {branch}",
    { "run": "git diff --shortstat | cut -d, -f1", "every": 20, "color": "muted", "click": "diff", "min_width": 100 },
    "{context.bar} {context.percent}",
    { "text": "{cost} · {cache} cached", "color": "yellow" },
    "{newline}",
    "{key.model:accent} model",
    "{key.harness:accent} harness",
    "{fill}",
    { "text": "◷ {output}", "run": "date +%H:%M", "every": 30 }
  ]
}
```

- **Hide something:** take its item out of `bar`. To turn the quota off altogether, also set
  `"plugins": { "usage": { "enabled": false } }`.
- **Shorter or longer:** `{context}` is `{context.bar} {context.percent} {context.tokens}`; `{path}` is the long
  form of `{folder}`.
- **Back to the default:** remove the key.

## Colors

By default the colors come from the terminal, or from the Omarchy theme if there is one (`"theme": "auto"`).
`"terminal"` always takes those of the terminal. `colors` replaces single roles, whatever the theme:

```json
{
  "colors": { "accent": "#ff8800", "border": "muted", "bg": "#101418" }
}
```

`eixo customize list colors` says what each role is for. Prefer a few roles over all of them. `bg` is unset by
default so that the terminal's background and transparency stay; `surface` is behind modals and code, `surface_alt`
behind the selected row. Set those along with `bg`.

An own theme is a file such as `themes/ocean.json`. `base` has the colors that are not in it (`auto`, `terminal` or
another own theme). `light` says whether it is a light theme; if left out, `bg` decides.

```json
{
  "base": "terminal",
  "light": false,
  "colors": {
    "bg": "#0b1c26",
    "surface": "#102733",
    "surface_alt": "#17394a",
    "fg": "#d6e6ee",
    "fg_bright": "#ffffff",
    "muted": "#6f8b99",
    "border": "#28495a",
    "accent": "#4fc3f7",
    "selection_bg": "#1d4a5f"
  }
}
```

Turn it on with `"theme": "ocean"`. `theme` also takes the path of such a file or of an Omarchy `colors.toml`. If
the environment variable `EIXO_THEME` is set, `theme` does nothing; `check` says so.

## Shortcuts

`shortcuts` maps a target to its keys. A target is a name from `eixo customize list shortcuts`, or any command:
ours (`/compact`), a plugin's (`/usage`), one of the harness (`//review`), also with text after it (`/copy code`).

```json
{
  "shortcuts": {
    "model": "Ctrl+P",
    "/compact": "Ctrl+F",
    "find": "",
    "/copy code": "Alt+C"
  }
}
```

- `""` takes the keys away. If keys were in use, do that for the target that had them, as with `find` here.
- One target has one set of keys. Setting it drops all its default keys.
- Keys are written `Ctrl+Alt+Shift+K`, in this order: `Ctrl+P`, `Alt+PageUp`, `Shift+Tab`, `Shift+Enter`, `F5`,
  `Ctrl+Space`. They need Ctrl or Alt, or are F1 to F12. `check` finds wrong and doubled ones.

## Plugins

Most wishes need none: the output of a command in the bar is an entry with `run`, and a new shortcut for a command
is a line in `shortcuts`. Write a plugin for a `/command` of its own, a card with rows, tabs or a list to pick
from, something that reacts to events, or an item that needs state or colors by value.

A plugin is a Lua 5.4 file, `plugins/<name>.lua`. This is `plugins/clock.lua`; put `{clock}` into `bar` to see it:

```lua
local function show()
  eixo.bar({ { "◷ ", "muted" }, { os.date("%H:%M"), "accent bold" } })
end

eixo.every(10, show)
show()
```

- **Read [plugins.md](plugins.md) before you write one.** It has every function, event and row of a card, and complete
  examples.
- `eixo customize copy usage` puts the code of the quota plugin (`{usage}`, `/usage` and its card) into the plugins folder:
  the full example, and the way to change it, as the copy runs in its place. Remove it again if it was only to read.
- Options are under `plugins` in `settings.json` and arrive as `eixo.options`. `enabled` turns a plugin off:

```json
{
  "plugins": {
    "usage": { "warn_at": 60, "alert_at": 85 },
    "clock": { "enabled": false }
  }
}
```

- Plugins load only from the user's folder, never from a project. They are not sandboxed: they run with all
  the user's rights, and no permission mode holds them back. Do not install code from elsewhere without showing it to
  the user.

## Other settings

`eixo customize list settings` has the rest of `settings.json`: each key with its value, its default, the values it
takes and what it does. Look there before you say that something cannot be changed. The keys are the ones of `/settings`,
where the user can change them, too. They are plain values, except for these:

```json
{
  "default_models": { "claudeAgent": { "model": "claude-opus-5-5", "effort": "high" } },
  "compaction": { "codex": { "backgroundCompaction": true, "autoCompactPercent": 80 } },
  "team_executor": { "driver": "codex", "model": "gpt-6-luna", "effort": "low" }
}
```

The harnesses are called `claudeAgent`, `codex`, `antigravity`, `cursor`, `opencode` and `pi` there. `default_models` counts
from the next `/new`. A harness's own settings, such as those of Claude Code, are not in this file.

## Rules

A rule is a standing instruction that eixo gives to every agent it starts: a file `rules/<id>.md` with one set of
instructions in it. The id has only `a-z`, `0-9`, `_` and `-`, 64 at most, and is not the name of a built-in rule. The
text is enough; the file can start with frontmatter between two `---` lines, one `key: value` per line, with any of
`description` (one line for `/rules`), `harnesses` (`all`, or a list such as `claude, codex`), `sessions`
(`interactive, executors` by default; `print` adds `eixo -p`) and `order` (100; lower goes first). With any other
key, harness or value the rule does not go out. Keep it short, as it goes into every session. A session keeps the
rules of its first prompt, so a change counts from the next `/new`, or when it is resumed (on Claude only after a
`/compact` then). `/rules` lists all rules, says what is wrong with one, and switches them on and off; `customize
check` does not look at them.
