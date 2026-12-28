# eixo

One terminal UI for the coding agents you already use: Claude Code, Codex, Antigravity, Cursor and others.

*Eixo* is Portuguese for axis, the part that everything else turns around.

![A conversation in eixo. Claude Code has fixed two functions, then the session switches to Codex, which reviews the change and finds a case that still fails.](assets/screenshots/hero.png)

Above, Claude Code fixes a bug. Then the same conversation goes on in Codex, which reviews the fix.

## Not a real harness

A *harness* is the program around a model that gives it tools and runs its loop. eixo is not one, and does not try to
be. It takes a **native first** approach:

- **Your harnesses do the work.** Claude Code, Codex, Antigravity and Cursor run with their own sign-ins, tools,
  compaction, permissions, skills, MCP support and resume.
- **eixo passes settings on.** You set the permission mode or the point of compaction once, and eixo puts it into the
  configuration of whichever harness is running. If a harness can do something, eixo uses that and does not rebuild it.
- **eixo adds what they lack:** one interface for all, switching the harness in the middle of a conversation, teams across
  harnesses, rules that hold for all of them, and plugins.

There is one exception. Some harnesses have subagents, and eixo still has its own [`/team`](#teams), because theirs run
only on their own models.

## Install

eixo runs on Linux and macOS, and is built from source. You need git, [Node.js](https://nodejs.org) 26 or newer with npm,
[Rust](https://rustup.rs) 1.91 or newer, a C compiler, and at least one [harness](#harnesses) that is installed and signed in.

```bash
curl -fsSL https://raw.githubusercontent.com/moraisp/eixo/main/scripts/install.sh | bash
```

The [script](scripts/install.sh) checks for these tools, gets the code into `~/.local/src/eixo` and the provider layer
(about 1 GB) into its `vendor/`, builds eixo and links it to `~/.local/bin/eixo`. The same line updates it later. If you
have a clone already, run `scripts/install.sh` in it.

Images need a terminal with the graphics protocol of Kitty: Kitty, Ghostty, WezTerm, Konsole or Herdr. Everything else
works in any terminal. To show more than plain images, eixo uses `ffmpeg` (video, audio), `pdftoppm` (PDF), Chromium or Chrome
(HTML), and optionally `magick` / `rsvg-convert` (extra image formats and SVG), if you have them.

## Quick start

```bash
cd your-project
eixo claude                                # or codex, agy, cursor
eixo codex -m luna --low "Fix the failing test"
eixo -c                                    # go on with the latest session of this folder
eixo claude -p "What does this do?"        # print the answer and exit
```

Without a name, eixo reopens the last harness, model and team mode you used — or, on a first run, the first installed of
Antigravity, Claude Code, Codex, Cursor, then the others. `eixo --help` lists all options.

In eixo, type a prompt and press `Enter`. `@` finds files, `/` lists the commands of eixo and `//` those of the harness.
`Ctrl+H` shows all shortcuts, and most of what you see can be clicked.

## Harnesses

| Harness | Start it with | State |
| --- | --- | --- |
| Claude Code | `eixo claude` | Covered by the live test suite |
| Codex | `eixo codex` | Covered by the live test suite |
| Antigravity | `eixo agy` | Covered by the live test suite |
| Cursor | `eixo cursor` | Covered by the live test suite. Needs no CLI: sign in with `/login`, or set `CURSOR_API_KEY` |
| Pi, OpenCode | `eixo pi`, `eixo opencode` | In the live test suite (with `--model`), not part of a normal run. [Parity notes](docs/architecture.md#harness-parity-and-local-models) |
| Kiro, Muse, fx, and agents that speak ACP | `eixo kiro`, `muse`, `fx`, `acp <agent>` | They have an adapter, but we do not test them. Expect rough edges |

The live suite runs each feature against the real harness with a real model. Not every harness can do everything, for
example Antigravity has no Auto mode. Where one cannot, eixo says so or uses the next best thing.

## What it does

### One conversation, any harness

`Alt+A` switches the harness and `Alt+M` the model, effort and speed. The next harness gets the whole conversation. If
that is more than its model can hold, it is summed up first.

| Harness | Model |
| --- | --- |
| ![The list of harnesses, with a switch for taking the conversation along](assets/screenshots/harness.png) | ![The list of models with their effort levels](assets/screenshots/model.png) |

- `/resume` lists saved sessions. `/fork` branches off, `/rewind` (`/undo`) goes back some turns without touching files,
  and `/rollback` (or clicking a message → **Rollback**) restores a pre-turn workspace snapshot and rolls back
  conversation turns after a two-step confirmation (with an optional toggle for recoverable outside-repo files, off by
  default; uncommitted/user edits since the target turn can be lost and new files removed, while git index/commits stay
  untouched).
- Type while the agent works, and the prompt waits for its turn. `Enter` again sends it into the running turn, `Esc` takes
  it back.
- After a network error the turn goes on by itself. It can also wait for a usage limit to reset.
- `//name` runs the harness's own `/name`.

### Read what happened

Thoughts and tools fold into short rows. Click one to see the output or the diff.

![A finished turn: files read, a failed test, the edit as an open diff, and the tests passing](assets/screenshots/conversation.png)

- `Ctrl+F` searches with inline highlights and minimap markers, `Ctrl+G` jumps to a turn, and `Ctrl+O` shows all changed files.
- `Alt+B` or `/bg` opens the output of commands in the background. Subagents show what they do in the same way.
- `/copy` takes the last answer or its code, and `/export` writes the conversation to a Markdown file.

Agents can show images, charts, diagrams, PDFs, video and comparisons in the conversation:

![A chart of the tide, drawn in the terminal between the tool calls and the answer](assets/screenshots/image.png)

### Decide what runs

`Shift+Tab` goes through five modes, which mean the same on every harness:

| Mode | What the agent may do |
| --- | --- |
| Plan | Read and plan. Edits are refused |
| Ask | Ask before commands and edits. The default |
| Edits | Edit files in the project. Other things ask |
| Auto | What the harness's own reviewer approves |
| Bypass | Everything, except what the harness's own safety checks ask about |

| A request | A question |
| --- | --- |
| ![A card that asks to allow a git command, allow it for the session, or deny it](assets/screenshots/approval.png) | ![A question from the agent with answers to choose from](assets/screenshots/question.png) |

In Plan mode the agent ends with a plan. Say what to change, or leave the mode with `/plan` and tell it to go on:

![A plan of five steps in a frame, and Plan as the current mode below](assets/screenshots/plan.png)

If a command needs a password or a token, you type it into a card. It goes to the command, and never to the model, the log
or the history.

![A card that shows the command and asks for the password](assets/screenshots/secret.png)

### Teams

With `/team on`, the agent you talk to can hand tasks to executors on any harness. Here Claude leads one executor on Codex
and one on Antigravity, which asks for permission:

![Claude has delegated two tasks. One executor works, the other waits for an approval](assets/screenshots/team.png)

An executor is a full session. Click it to read along, steer it or stop it. It can work in a git worktree of its own, sees
what the others do, and may never do more than the session that leads it. [More on teams](docs/team.md)

![The conversation of the Codex executor: the task it got, its edits and its report](assets/screenshots/team-executor.png)

### Rules, skills and MCP servers

| Rules | Skills |
| --- | --- |
| ![The list of rules, each with a check box and its size](assets/screenshots/rules.png) | ![The list of skills with their descriptions](assets/screenshots/skills.png) |

- **Rules** are standing instructions in Markdown files, for all harnesses or for some. Each harness gets them through the
  strongest channel it has, mostly the system prompt. [More on rules](docs/rules.md)
- **Skills** from the folders of all harnesses are in one list, `/skills`. `/skill:<name>` runs one.
- **MCP servers** can be switched on and off for a session with `/mcp`.

### Keep an eye on limits

| Usage | Context |
| --- | --- |
| ![Session and weekly limits of Codex, with the time until they reset](assets/screenshots/usage.png) | ![What fills the context, and when it is compacted](assets/screenshots/context.png) |

`Ctrl+U` shows the limits of your plans, as far as a provider reports them. `/context` shows what fills the context and sets
when the harness compacts it. `/compact` does it now.

## Commands and shortcuts

`Ctrl+H` lists all of them. The most useful ones:

| Keys | | Command | |
| --- | --- | --- | --- |
| `Alt+A` | Harness | `/new`, `/resume`, `/fork` | Start, reopen or branch a session |
| `Alt+M` | Model, effort, speed | `/rewind [n]`, `/rollback [n]` | Go back turns (context only, or with file rollback) |
| `Shift+Tab` | Permission mode | `/continue` | Go on with an interrupted turn |
| `Ctrl+T` | Fold or open all steps | `/team` | Work with executors |
| `Alt+↑` `Alt+↓` | Previous, next prompt | `/rules`, `/skills`, `/mcp` | What agents get |
| `Ctrl+F` `Ctrl+G` | Find, jump to a turn | `/context`, `/compact` | The context window |
| `Ctrl+O` | Changed files | `/usage`, `/status` | Limits, session and sign-in |
| `Alt+B` | Commands in the background | `/diff`, `/doc <file>` | Read changes or a file |
| `Ctrl+V` | Paste text, a file or an image | `/copy`, `/export` | Take an answer or all of it along |
| `Ctrl+S` | Put a draft aside | `/login`, `/logout` | Sign in to a harness |
| `Esc` | Interrupt | `/settings`, `/plugins` | Change eixo |

## Make it yours

`/settings` changes the bottom bar, colors, shortcuts, plugins and everything else. The same is in plain files in
`~/.config/eixo/` (macOS: `~/Library/Application Support/eixo/`), and most changes apply at once.
Plugins, hooks and commands in the bar wait until you type `/reload`, because agents can write these files, too.

| Bar | Colors |
| --- | --- |
| ![The tab Bar of the settings, with the entries of the bottom bar](assets/screenshots/settings-bar.png) | ![The tab Colors of the settings, with a list of color roles](assets/screenshots/settings-colors.png) |

You can also just ask an agent, such as "put a clock into the bar and use light colors". eixo brings a skill that tells it
how to change any setting, write rules, clean up skills, connect a multiplexer and update eixo, and `eixo customize check` finds
mistakes. This is a changed bar with a light theme:

![A conversation in light colors, with another bar that ends in a clock](assets/screenshots/light.png)

- **Theme:** eixo uses your terminal's colors (or the active Omarchy theme when present) unless you choose a theme. The pictures here use themes of their own.
- **Plugins** are Lua files that add commands, cards and items for the bar. `/usage` is one:
  `eixo customize copy usage` gives you a copy to change.
- **Hooks** are your own commands for opening files, showing background tasks or subagents, and asking for passwords.
  With them, subagents and executors open in panes of your terminal multiplexer: `eixo --setup=herdr` configures Herdr
  (hooks, media viewer mod and launcher entry), and for tmux and others ask an agent. The skill brings what it needs,
  with a script for tmux.

[More on customization](docs/customization.md)

## How it works

The TUI is written in Rust and only draws and takes input. A daemon on Node.js runs the harnesses and talks to the TUI over
a Unix socket. It uses the provider layer of T3 Code, without changes, at the commit named in `vendor/UPSTREAM`.
The [architecture](docs/architecture.md) has the details, and [performance](docs/performance.md) the measurements.

## Security

eixo has no sandbox. An agent that may run commands can do what your user can do, and the modes protect from mistakes, not
from everything. Before the first start in a project that brings hooks or MCP servers of its own, eixo asks if you trust it.
Read [SECURITY.md](SECURITY.md) before you use Bypass or open a project of someone else.

## Development

```bash
scripts/upstream.sh setup --dev     # the provider layer, with the tools for the type check
scripts/upstream.sh update          # move to its newest version, if our tests still pass

cargo fmt && cargo clippy --all-targets && cargo test
cd bridge && npm run typecheck && npm test
```

These tests call no model. The live suite does and costs tokens; [AGENTS.md](AGENTS.md) says how to run it. It also has the
code map and the rules for changes, for people as much as for agents. If a newer provider layer breaks something, the skill
`update-upstream` in `.agents/skills/` tells an agent how to repair it. Known gaps are in the [backlog](docs/backlog.md).

## Credits

eixo would not exist without [T3 Code](https://github.com/pingdotgg/t3code) by T3 Tools Inc. and its contributors (MIT). Its
adapters start the harnesses and speak their protocols. Thank you for building them, and for sharing them.

The names and logos of the harnesses belong to their owners. eixo is not affiliated with any of them.
[THIRD_PARTY.md](THIRD_PARTY.md) has the details.

## License

[MIT](LICENSE).
