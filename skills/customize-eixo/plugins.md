# Plugins of eixo

A plugin is `plugins/<name>.lua`, or `plugins/<name>/init.lua` if it has more files (`require("other")` then loads
`plugins/<name>/other.lua`). A name has letters, digits, `-` and `_`. One named like a built-in plugin takes its
place. Saving a `.lua` file starts all plugins anew, with fresh state. What has to last goes into a file of another kind,
such as `eixo.dir .. "/<name>.json"`: writing that one does not start them again.

How it works:

- The file runs once from top to bottom and registers what it wants: an item of the bar, commands, timers, events.
- Nothing waits. `eixo.run` and `eixo.call` return at once and answer through a function that you give them.
- A plugin never draws. It hands over text, rows and colors, and eixo lays them out.
- Lua 5.4 with its standard library, but without `os.execute`, `os.exit`, `io.popen`, `debug`, C modules and the
  standard streams. `print` writes to the plugin log (path in `eixo customize list`), and so do errors.
- Its items show in the main session, not while an executor of a team is on screen.
- One call into a plugin may take 400 ms, and a plugin may use 64 MB. It may ask for 50 things a second (toasts,
  commands, calls); more are dropped. It may have 200 timers and 200 event handlers, so do not start any in the
  function of a card. An error is shown in a toast; the plugin goes on with the next call. One that takes too long
  five times within 15 seconds loses its timers and events until a plugin file is saved.
- The 400 ms are checked between steps of Lua. One slow step holds up eixo until it is done: a pattern with several
  `.-` or `?` on a long text, or reading a pipe with `io.open`. Leave such work to a command in `eixo.run`.

`eixo customize check` starts the plugins without carrying out what they ask eixo for, so it finds errors in the
main part of the file, but not those in commands, timers and answers. Ask the user to try these, and read the log.
What the main part does by itself, such as writing a file with `io.open`, does happen.

## What a plugin may do

**All that the user may.** The limits above are against mistakes. They are no sandbox, and eixo asks nobody before
a plugin does something. A plugin can:

- read, change and delete any file of the user, and run any command, in every permission mode, also in Plan
- read prompts, answers and tool output of the session, through `eixo.on`
- run commands of eixo and send prompts (`eixo.slash`), so it can also change the permission mode
- answer the approvals that an agent waits for, and change its permissions (`eixo.call`)

It starts as soon as its file is saved, in every open eixo and without a question. So whoever can write to the plugins
folder can run code as the user, an agent too. eixo never loads plugins from a project. Read a plugin from elsewhere
before you put it there, and show it to the user.

## Text and styles

**Content** is a string, a number, or a list of pieces. A **piece** is a string or `{ "text", "style" }`. So one styled
piece is `{ { "text", "red" } }`, with two pairs of braces. Line breaks become spaces. Styles are words as in the
bar: `"orange bold"`, `"#ffffff on red"`, `"muted italic"`.

## Showing something

| Function | What it does |
| --- | --- |
| `eixo.bar(content, options)` | Sets what `{name}` in the bar shows, until it is set again. Empty content or `nil` hides it. The user has to have `{name}` in `bar` |
| `eixo.open(card)` | Opens a card (below): a table, or better a function that returns one. Closes whatever else is open |
| `eixo.close()` | Closes the card. `on_close` does not run |
| `eixo.is_open()` | Whether the plugin's card is open |
| `eixo.toast(text)` | Shows a short message |

Options of `eixo.bar`: `part = "x"` sets `{name.x}`, so a plugin can have several items. `click` is a function, a
shortcut target such as `"model"`, or a command such as `"/usage"`; by default a click does nothing.

## When it runs

| Function | What it does |
| --- | --- |
| `eixo.command(spec)` | Adds a `/command`. `name` (letters, digits, `-`, `_`) and `run` are needed; `description` is for the menu, `shortcut` the default keys, such as `"Alt+W"`. `run(text)` gets what was typed after the command. Commands of eixo itself and of other plugins are taken. It runs at once, also during a turn |
| `eixo.on(event, run)` | Calls `run(payload, event)` at each event (below). `"*"` is all of them, which is a lot while text streams in |
| `eixo.every(seconds, run)` | Calls `run()` again and again, at least 0.25 seconds apart, the first time after that time. Returns a function that stops it |
| `eixo.after(seconds, run)` | Calls `run()` once, after at least 0.05 seconds. Returns a function that stops it |

## Doing something

| Function | What it does |
| --- | --- |
| `eixo.run(command, options, callback)` | Runs a command. A string goes to `sh -c`; a list such as `{ "git", "switch", branch }` runs without a shell, so use it for text from outside. `options` can be left out: `cwd` (the session's folder), `stdin` (text), `timeout` (seconds, 30). After that time the command is ended, with all it has started |
| `eixo.slash(text)` | Runs a command as if it was typed: `eixo.slash("/compact")`. Text without a slash goes to the agent as a prompt |
| `eixo.compose(text)` | Puts text into the input box, at the cursor. It is not sent |
| `eixo.call(method, params, callback)` | Calls the daemon. This is internal and may change; `usage.summary` in the usage plugin is an example |

`callback(result, err)`: `result` is `nil` and `err` a text if it did not work. For `eixo.run` that is a command that
could not start or took too long. Otherwise `result` has `code` (`nil` if a signal ended it), `stdout` and `stderr`,
of which the first MB is kept. A command that fails is no `err`, so look at `code`.

## Knowing something

| Name | What it is |
| --- | --- |
| `eixo.name` | Name of the plugin |
| `eixo.options` | Its table in `plugins` of `settings.json`, without `enabled`. Empty if there is none |
| `eixo.dir` | The folder that its file is in. `nil` for a built-in plugin |
| `eixo.session()` | The session as it is now (below) |
| `eixo.harnesses()` | All harnesses (below). What is set up is asked for at the first call, and `harnesses.updated` says when it is known |
| `eixo.harness(id)` | `id`, `name`, `icon` and `color` of one harness |
| `eixo.key(target)` | The keys of a shortcut target or command, such as `"Ctrl+U"`, or `nil` |
| `eixo.fmt.tokens(n)` | `"18.8k"`, `"1.05M"` |
| `eixo.fmt.usd(n)` | `"$3.20"`, with more digits below a dollar |
| `eixo.fmt.countdown(time)` | `"resets in 2h 5m"` for a UTC time such as `"2026-01-31T10:00:00Z"`, `nil` if it cannot be read |
| `eixo.fmt.expiry(time)` | A text about when a prompt cache ends, and `"warm"`, `"soon"` or `"expired"`. `nil` if it cannot be read |
| `eixo.json.encode(value)` | JSON text |
| `eixo.json.decode(text)` | A Lua value; an error if it is no JSON, so use `pcall`. `null` is `nil` |

### `eixo.session()`

What is not known is `nil`. A plugin starts before the session is ready, so `id` can be `nil` at first.

| Field | What it is |
| --- | --- |
| `id` | ID of the session, `nil` until it is ready |
| `driver`, `harness`, `display_name` | `"claudeAgent"`, `"Claude"`, and its name in full |
| `model`, `model_id` | Name to show, and the model as its harness calls it |
| `effort`, `speed` | `"high"`; `"fast"` or `nil` |
| `mode` | Permission mode: `"plan"`, `"ask"`, `"edits"`, `"auto"` or `"bypass"` |
| `cwd`, `branch`, `worktree` | Folder, git branch, name of the git worktree |
| `title`, `running`, `turns` | Title, whether a turn runs, number of turns |
| `context` | `used` and `window` in tokens, `percent` (0 to 100), `compact_at` (percentage at which it is compacted) |
| `tokens` | `turns` (counted turns), `input`, `cached`, `output`, `reasoning` (tokens), `priced_turns`, `cost`, `saved` (by the cache), `fast_premium` (US dollars at API prices), `cache_percent`, `cache_expires_at` (UTC time) |
| `team` | `on`, `executors` (number), and what they used: `input`, `cached_percent`, `output`, `cost` |

### `eixo.harnesses()`

A list of tables with `id` (as `driver` above), `name`, `icon` (a character), `color` (a color role), `configured`
(it is set up) and `usage` (it can tell its quota).

## Events

Only events of the main session arrive, not those of a team's executors.

| Event | When, and what is in the payload |
| --- | --- |
| `session.changed` | Another session is on screen, also the first one. No payload |
| `harnesses.updated` | `eixo.harnesses()` knows more now. No payload |
| `turn.started` | A turn has begun: `text` (the prompt) |
| `turn.completed` | A turn has ended: `status` (`"completed"`, `"failed"`, `"interrupted"`), `failure` (`message`). `isBackgroundCompaction` is true if it only was a compaction |
| `runtime_request.updated` | The agent asks something, or has its answer: `request` with `status` (`"pending"` while it waits) and `kind` |
| `usage.updated` | New token counts or quota: `quotaPill` (short text), `windows`, `stale` (true: the harness does not answer now, and the windows are from before) |
| `session.title` | The session has a new title |
| `session.error` | Something went wrong: `message` |

All but the first two come from the daemon, and `"*"` shows more of them. Their payloads are internal and may change,
so check for `nil`. `eixo.session()` already knows of the event when `run` is called.

## Cards

`eixo.open` takes a table, or a function that returns one. With a function the card stays right by itself: it is
called again after everything that runs in the plugin (a click, an answer, a timer) and when the session changes.
So there is nothing to update by hand: change your variables. The function must only build the table. Do not call
`eixo.run`, `eixo.call` or `eixo.open` in it, as each answer would call it again.

| Field of a card | What it is |
| --- | --- |
| `title` | Title, a string |
| `badge` | At the right of the title: a string or `{ "text", "color" }` |
| `rows` | List of rows |
| `tabs` | List of `{ label = , selected = , active = , right = , run = }`. `selected` is the open one, `active` puts a dot before it, `right` puts it at the right end, where the arrow keys pass it by, so give it a key in `actions` too. `run()` is called when it is chosen, and has to remember that |
| `actions` | List of `{ key = , label = , run = }`, shown at the bottom. `key` is one character (`"r"`) or keys such as `"Ctrl+R"` |
| `on_close` | Called when the user closes the card, or something else opens in its place |

A row is one of these:

| Row | What it shows |
| --- | --- |
| `"text"` or a list of pieces | Text, wrapped if it is long. `""` is an empty line |
| `{ heading = "text" }` | A heading |
| `{ divider = true }` | A line |
| `{ label = "Plan", value = content }` | A label with something beside it. Labels are aligned. A label can also be one styled piece, `{ "Plan", "cyan" }` |
| `{ label = "week", gauge = 42, note = "text", color = "green" }` | A gauge from 0 to 100. `note` and `color` (one color) can be left out; then it is green, yellow from 70 and red from 90 |

Any row but a divider can also have `run = function() … end`. Then it can be picked with the arrow keys and Enter, or
a click. Picking does not close the card; call `eixo.close()` for that. Without such rows the arrow keys scroll. Left and
right change tabs, Esc closes.

## Example: an item with a timer

`plugins/branches.lua`, shown by `{branches}`: how many files are not committed, in color, and by click the diff. It
asks again every 30 seconds and after each turn.

```lua
local warn_at = eixo.options.warn_at or 10

local function refresh()
  eixo.run({ "git", "status", "--porcelain" }, { timeout = 5 }, function(result, err)
    if err or result.code ~= 0 then return eixo.bar(nil) end
    local _, count = result.stdout:gsub("\n", "")
    if count == 0 then return eixo.bar({ { "✓ clean", "green" } }) end
    local color = count >= warn_at and "red bold" or "yellow"
    eixo.bar({ { "± ", "muted" }, { count .. " changed", color } }, { click = "diff" })
  end)
end

eixo.every(30, refresh)
eixo.on("turn.completed", refresh)
eixo.on("session.changed", refresh)
refresh()
```

Its option and its place in the bar:

```json
{
  "plugins": { "branches": { "warn_at": 25 } },
  "bar": ["{harness} {model}", "{folder} {branch} {branches}", "{context}", "{usage}"]
}
```

## Example: a command with a card and a list to pick from

`plugins/switch.lua`: `/switch` lists the git branches, and Enter goes to one. `/switch feat` shows those with "feat" in
their name.

```lua
local branches, problem, filter = nil, nil, ""

local function load()
  eixo.run({ "git", "branch", "--format=%(refname:short)", "--sort=-committerdate" }, function(result, err)
    branches, problem = {}, err
    if not result then return end
    if result.code ~= 0 then problem = result.stderr end
    for name in result.stdout:gmatch("[^\n]+") do table.insert(branches, name) end
  end)
end

local function switch_to(name)
  eixo.close()
  eixo.run({ "git", "switch", name }, function(result, err)
    if err or result.code ~= 0 then
      eixo.toast("Could not switch: " .. (err or result.stderr))
    else
      eixo.toast("On " .. name)
    end
  end)
end

local function card()
  local rows = {}
  if problem then
    table.insert(rows, { { problem, "red" } })
  elseif not branches then
    table.insert(rows, { { "Loading…", "muted" } })
  end
  local current = eixo.session().branch
  for _, name in ipairs(branches or {}) do
    if name:find(filter, 1, true) then
      local here = name == current
      table.insert(rows, {
        { here and "● " or "  ", "green" },
        { name, here and "fg_bright bold" or "fg" },
        run = function() switch_to(name) end,
      })
    end
  end
  if branches and not problem and #rows == 0 then
    table.insert(rows, { { "No such branch", "muted" } })
  end
  return {
    title = "Branches",
    badge = { filter, "cyan" },
    rows = rows,
    actions = { { key = "r", label = "reload", run = load } },
  }
end

eixo.command({
  name = "switch",
  description = "Go to another git branch",
  shortcut = "Alt+S",
  run = function(text)
    branches, problem, filter = nil, nil, text
    load()
    eixo.open(card)
  end,
})
```

The largest example has tabs, gauges, options, events and calls to the daemon: `eixo customize copy usage`.
