# eixo

https://github.com/user-attachments/assets/2b9a6473-84b4-4760-b5cc-80afeaec8511

*2 min 25 sec · [How we recorded the demo with scripted replies](scripts/video/README.md)*

**Switch coding agents mid-conversation or run them as a team.**

eixo brings Claude Code, Codex, Cursor, Antigravity, Pi and OpenCode into one terminal UI. Each keeps its own sign-in and tools.

[Install](#install) · [Rollback](#rollback) · [Teams](#teams) · [Quick reference](docs/guide.md) · [What’s new](CHANGELOG.md#unreleased)

## Install

Build from source on **Linux or macOS** with Git, [Node.js 26+](https://nodejs.org/) and npm, [Rust 1.91+](https://rustup.rs/) and a C compiler.

```sh
curl -fsSL https://raw.githubusercontent.com/moraisp/eixo/main/scripts/install.sh | bash
```

Run the same command to update. In your project directory, start an agent you’ve signed in to.

```sh
eixo claude "Show me where we format dates"
eixo codex      # start a fresh conversation in Codex
eixo            # reuse your last model, effort, speed and team setup
eixo -c         # continue the latest conversation in this folder
```

Cursor works without a CLI. Run `eixo cursor` and type `/login`. [More launch options](docs/guide.md#launch)

Type `@` for files, `/` for eixo commands, `//` for the agent’s own commands and **Ctrl+H** for shortcuts.

**Ask** is the default. **Shift+Tab** changes [permissions](docs/permissions.md). eixo has no sandbox. [Read the security guide](SECURITY.md) before using Bypass or opening an unfamiliar project.

## Switch agents mid-conversation

Claude Code adds a tide clock. Press **Alt+A** to hand the conversation to Codex for review. It finds a time that can’t exist.

![Codex reviews the change after a handoff. Search highlights 28:14 in the failing test and the reply. The expected time is 04:14 tomorrow.](assets/screenshots/handoff.png)

**Ctrl+F** finds `28:14` even inside folded output. **Enter** jumps to the next match. **Ctrl+O** shows the changed files.

## Rollback

A quick fix turns `28:14` into `04:14`, but the date is still wrong. Choose what to keep.

| Command | Conversation | Files |
| --- | --- | --- |
| `/fork` | Branch the conversation | Shared workspace |
| `/rewind 1` | Drop the last turn | Keep the edits |
| `/rollback 1` | Drop the last turn | Restore the pre-turn snapshot |

![Rollback previews the prompt and affected turns. Outside files are unchecked and Cancel is selected.](assets/screenshots/rollback.png)

**Rollback can overwrite your own later edits and remove new files.** It asks twice and leaves Git commits and the index alone. [Snapshot limits](docs/guide.md#rollback-limits)

## Teams

Type `/team on` and ask Claude to split the work. Click an executor to follow along, steer it or stop it.

![Claude handles the date arithmetic. The Agents panel shows Codex running a regression test and Cursor waiting for approval.](assets/screenshots/agents.png)

Press **Alt+M** to choose models for your [team](docs/team.md). Executors can work in separate Git worktrees. With `eixo --setup=herdr`, you can follow each one in a side pane.

## See the result

Ask for a chart, a screenshot comparison or a PDF preview right in the conversation. Inline media needs a terminal with Kitty graphics support.

![A chart in the terminal marks both high tides at Faro. The original image opens from the conversation.](assets/screenshots/image.png)

[Shortcuts and examples](docs/guide.md) · [Themes and Lua plugins](docs/customization.md) · [Rules](docs/rules.md) · [Architecture](docs/architecture.md) · [Contributing](AGENTS.md)

Built on the [T3 Code](https://github.com/pingdotgg/t3code) provider layer. [MIT](LICENSE) · [Third-party credits](THIRD_PARTY.md)
