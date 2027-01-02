# eixo quick reference

[Launch](#launch) · [Shortcuts](#shortcuts) · [Rollback limits](#rollback-limits) · [Permissions](#permissions) · [Media](#media) · [Customization](#customization) · [Development](#development)

## Launch

The [installer](../scripts/install.sh) builds from source in `~/.local/src/eixo` and links the binary to `~/.local/bin/eixo`.
Allow roughly 1 GB for the provider layer alone. If you have a clone, run `scripts/install.sh` there.
Add `~/.local/bin` to your `PATH` if your shell can’t find `eixo`.

| Start | Agent |
| --- | --- |
| `eixo claude` | Claude Code |
| `eixo codex` | Codex |
| `eixo agy` | Antigravity |
| `eixo cursor` | Cursor. Use `/login` or set `CURSOR_API_KEY`. No CLI required. |
| `eixo pi`, `eixo opencode` | Pi and OpenCode. See [local models and feature support](architecture.md#harness-parity-and-local-models). |
| `eixo kiro`, `eixo muse`, `eixo fx`, `eixo acp <agent>` | Experimental adapters outside the live test suite |

```sh
eixo codex -m luna --low "Fix the failing test"
eixo claude -p "What does this project do?"    # print the answer and exit
eixo --team                                   # start with a team
eixo -c                                       # resume in this directory
eixo --help
```

With no arguments, eixo starts a new conversation with your last setup. On first launch it picks an available agent.
The program that runs the model and its tools is called a *harness* in eixo. Press **Alt+A** to switch harnesses.
You can take the conversation with you. If it exceeds the next model’s context window, eixo summarizes it first.

| Alt+A · Harness | Alt+M · Model, effort and speed |
| --- | --- |
| ![Harness picker with the option to carry the conversation over](../assets/screenshots/harness.png) | ![Model picker showing effort levels](../assets/screenshots/model.png) |

## Shortcuts

Press **Ctrl+H** for your current bindings. Remap them in `/settings` → **Shortcuts**.

| Action | Keys or command |
| --- | --- |
| Search the conversation or jump to a turn | `Ctrl+F` or `Ctrl+G` |
| Move between prompts | `Alt+↑` / `Alt+↓` |
| Fold or open all steps | `Ctrl+T` |
| Inspect changes or read a file | `Ctrl+O` or `/diff`, `/doc <file>` |
| Follow a background command | `Alt+B` or `/bg` |
| Check limits or session details | `Ctrl+U` or `/usage`, `/status` |
| Paste text, an image or a file | `Ctrl+V` |
| Put a draft aside | `Ctrl+S` |
| Interrupt or continue a turn | `Esc`, `/continue` |
| Start, reopen or branch a conversation | `/new`, `/resume`, `/fork` |
| Copy an answer or save the conversation as Markdown | `/copy`, `/export` |

Type while an agent works and press **Enter** to queue your next prompt. Press **Enter** again to steer the running
turn with it, or **Esc** to take it back. Click a step to see the output or diff.

![A failed test, the open diff and a passing test in one turn](../assets/screenshots/conversation.png)

For parallel work, [start a team](team.md#using-it). Click an executor to read its conversation or address it directly.

```text
/team view tests
/team steer tests Include the case where the month changes.
/team stop tests
```

![An executor’s task, edits and report](../assets/screenshots/team-executor.png)

## Rollback limits

`/rewind 1` (also `/undo 1`) removes the last turn from the conversation and keeps the files as they are.
`/rollback 1` also restores the workspace. You can click a message and choose **Rollback** to target a particular turn.

- **Save any later edits you want to keep first.** Rollback can discard your own changes and remove new files.
  The Git index and commits stay as they are.
- Snapshots live in the daemon. It retains up to 64 turns, with limits on file size, memory and entry count.
  Older snapshots may expire sooner. Folders outside Git support up to 2,000 files.
- Files outside the project are excluded by default. If you opt in, only recoverable edits are eligible.
  Check the warning if any files were skipped. A partial restore can leave the conversation rewound.

[How snapshots and recovery work](architecture.md#the-way-of-a-prompt) · [Benchmarks](performance.md#file-rollback-capture-and-metadata-retention)

## Permissions

**Shift+Tab** cycles through Plan, Ask, Edits, Auto and Bypass where supported. Use `/mode` to pick one.
Read [what each mode allows](permissions.md#modes) and the [security guide](../SECURITY.md).

| Approve a command | Answer a question |
| --- | --- |
| ![Allow a Git command once, allow for the session or deny](../assets/screenshots/approval.png) | ![A question with a choice of answers](../assets/screenshots/question.png) |

Use the secret card when a command needs a password or token. Only the command receives the value.
Keep secrets out of ordinary prompts.

![A secret card shows which command will receive the password](../assets/screenshots/secret.png)

## Media

Inline previews use the Kitty graphics protocol in terminals such as Kitty, Ghostty, WezTerm, Konsole and Herdr.
Install `ffmpeg` for video and audio, `pdftoppm` for PDFs and Chromium or Chrome for HTML.
`magick` and `rsvg-convert` add support for other image formats and SVG.

Antigravity sends every image, sound and video in a conversation again with each request, so large files slow down every
answer. With `magick` and `ffmpeg`, eixo gives it small copies at the detail its models can use, and only the part of a
sound or video that it asked for. Your files stay as they are. `/settings lean_agent_media off` turns this off. Files that
are already in a conversation stay large until you run `/compact`.

## Customization

Try asking your agent to “add a clock to my bar and use a light theme.” The bundled
[customization skill](../skills/customize-eixo/SKILL.md) explains the files and `eixo customize check` checks them.

![A light theme with a clock in the bottom bar](../assets/screenshots/light.png)

- `/settings` edits the bar, colors, shortcuts and plugins. Files live in `~/.config/eixo/` on Linux and
  `~/Library/Application Support/eixo/` on macOS. Review plugins, hooks and bar commands before you apply them with `/reload`.
- `/rules` controls [standing instructions](rules.md). Use `/skills` to find a skill, `/skill:<name>` to run it
  and `/mcp` to toggle servers for the session.
- `/usage` is a Lua plugin. Run `eixo customize copy usage` to adapt it. `/context` shows what fills the context window
  and lets you adjust compaction. Use `/compact` to compact now.

| Provider limits | Context window |
| --- | --- |
| ![Codex usage and reset times](../assets/screenshots/usage.png) | ![Context usage and compaction threshold](../assets/screenshots/context.png) |

[Plugins, themes, hooks and terminal multiplexers](customization.md)

## Development

The Rust TUI talks to a Node.js daemon over a Unix socket. The daemon uses the unmodified T3 Code provider layer
pinned in [vendor/UPSTREAM](../vendor/UPSTREAM).

The full test suite uses Python 3 for Herdr and either FFmpeg (`ffmpeg`) or ImageMagick 7 (`magick`) for
high-resolution previews. Run these checks from the repository root.

```sh
scripts/upstream.sh setup --dev
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
(cd bridge && npm run typecheck && npm test)
node --test scripts/e2e/test/*.test.mjs
cargo build --release --locked
```

These checks call no models. Live checks consume quota. See [the contributor guide](../AGENTS.md#live-checks)
for targeted runs and [the backlog](backlog.md) for known gaps.
