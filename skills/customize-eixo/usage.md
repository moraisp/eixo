# Using eixo

eixo is a terminal UI for the coding agents (harnesses) that the user has: Claude Code, Codex, Antigravity, Cursor, Pi, OpenCode
and others. The harness does the work, with its own tools, login and limits.

`eixo --help` lists the options, and `Ctrl+H` or `/help` in eixo all commands and keys, as they are set now. Look there
before you name a key. **Only the user can type a `/command`.** You cannot run one from a tool, so say what to type.

## Start and come back

| | |
| --- | --- |
| `eixo claude`, `codex`, `agy`, `cursor`, … | Start with a harness. Without one, the first that is installed |
| `eixo codex -m luna --low "Fix the test"` | With a model, an effort and a prompt |
| `eixo -c`, `eixo --resume` | The latest session of this folder, or choose one |
| `eixo -p "…"` | Print the answer and exit, for scripts. Nobody can approve there, so pass a mode such as `--edits` |
| `eixo --team` | With a team, see below |

What to start with by default is `default_models` and `default_permission_mode` in `settings.json`. For a fixed harness, an
alias in the shell does it: `alias e='eixo codex'`.

## In a session

- **Another harness or model:** `Alt+A`, `Alt+M`. The next harness gets the conversation.
- **Type while the agent works:** the prompt waits. `Enter` again sends it into the running turn, `Esc` takes it back.
- **`Esc`** stops the turn. Twice stops it by force.
- **`@`** finds files, **`/`** lists eixo's commands and **`//`** those of the harness: `//review` runs its own `/review`.
- **`/new`, `/resume`, `/fork`, `/rewind [n]`** start, reopen, branch and go back. `/continue` goes on after an error.
- **`/context`** shows what fills the context, **`/compact`** sums it up. **`/usage`** shows the limits of the plan.
- **`/diff`** shows changed files, **`/doc <file>`** a file, **`/bg`** the commands in the background.
- **`/copy`** takes the last answer or its code, **`/export`** writes the conversation to a file.
- **`/login`, `/logout`** sign in to the harness and out.

## What agents may do

`Shift+Tab` or `/mode` changes it for this session, `default_permission_mode` for new ones.

| Mode | What runs without asking |
| --- | --- |
| Plan | Reading. Nothing is changed |
| Ask | Reading. Commands and edits ask |
| Edits | Also edits inside the project |
| Auto | What the harness's own reviewer lets through. Antigravity has no such mode |
| Bypass | Everything, but for the harness's own safety checks |

`/bypass` lifts the limits of all sessions until eixo closes. A password that a command needs is asked for in a card, and goes
to the command, not to the agent.

## Teams

The session that the user types in leads, and gives work to executors: full sessions on any harness and model.

- `/team on` and `/team off`, or the Team tab of `Alt+M`, which also sets the harness and model of executors (`team_executor`).
- A click on an executor above the input shows its conversation, `Esc` goes back. `/team steer <executor> <text>` writes to it.
- All settings start with `team_`. [hooks.md](hooks.md) shows executors in panes of a multiplexer.

## Update eixo

Find the clone first: `readlink -f "$(command -v eixo)"` is `<clone>/target/release/eixo`. If `git -C <clone> status --short`
prints something, the user has changes of their own there: ask before you go on.

```
git -C <clone> pull --ff-only && <clone>/scripts/install.sh
```

It builds, so it takes a while. Open windows take the new version by themselves once nothing runs, and keep their
sessions. If the pull is refused, say why; do not reset. `eixo --version` shows the version. The script names tools that are
missing or too old, such as Node.js or Rust.

If eixo is not installed yet, or the clone is gone, this gets and builds it:

```
curl -fsSL https://raw.githubusercontent.com/moraisp/eixo/main/scripts/install.sh | bash
```

To remove eixo: `~/.local/bin/eixo`, the clone, and the folders of settings, sessions and cache (below). Ask first; the
sessions are gone with them.

## When something is wrong

- `/status` shows the harness, its login and the daemon. `eixo --daemon-info` prints the daemon's part.
- `eixo customize check` for settings, `plugins.log` for plugins (`eixo customize list` has the path).
- `logs/daemon.log` in the data folder: the last lines name most errors of a harness. Do not paste it to others unread, as it
  can have paths and names of projects.
- A harness does not start: run its own command once, such as `claude` or `codex`, and see if it is signed in.
- No images: the terminal needs the graphics of Kitty (Kitty, Ghostty, WezTerm, Konsole), and no tmux or Zellij around it.
- **Never end the daemon**, by `kill` or otherwise: this conversation runs in it, and so do those of the other windows.
  `/reload daemon` starts it anew once nothing runs.

| Folder | Linux | macOS |
| --- | --- | --- |
| Settings | `~/.config/eixo` | `~/Library/Application Support/eixo` |
| Sessions, logs | `~/.local/share/eixo` | `~/Library/Application Support/eixo` |
| Cache | `~/.cache/eixo` | `~/Library/Caches/eixo` |

`EIXO_CONFIG_DIR`, `EIXO_DATA_DIR` and `EIXO_CACHE_DIR` name others.
