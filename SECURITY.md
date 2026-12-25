# Security

eixo runs coding agents (Claude Code, Codex, Cursor, agy and others) with your user account. It has no
sandbox of its own: an agent that may run a command can do what you can do.

## Report a problem

Please do not open a public issue. In the **Security** tab of the GitHub repository, choose **Report a
vulnerability**. Say what an attacker needs, what they get, and how to reproduce it. Fixes go into the
latest version.

## Whom eixo trusts

- **You, and every program that runs as you.** The daemon listens on a Unix socket that only your user can
  open. Whatever runs as you can use it, change modes and answer requests, and so can a command that you
  allowed an agent to run.
- **The harnesses.** They keep their own sign-ins, talk to their providers and decide in Auto mode. What an
  agent reads goes to its provider.
- **Your own files** in the configuration folder: settings, hooks, rules and plugins.

It does not trust other users of the computer, web pages, what a model writes, or the files of a project.

## What the modes protect from

| Mode | Runs without asking |
| --- | --- |
| Plan, Ask | Reading, plain read-only commands such as `git status`, and `show_media` |
| Edits | The above, and edits inside the project. Not to files that git, a shell, an editor or an agent runs by itself, such as `.git`, `.claude`, `.vscode` or `.bashrc` |
| Auto | What the reviewer of the harness approves. It is a model and can be wrong |
| Bypass | Everything, except what the harness's own safety checks stop |

Codex is different in Edits: its own sandbox confines commands to writing inside the project and has no
network, so there they run without asking, and it protects `.git` and `.codex` but not every file named above.

The modes protect you from an agent that makes a mistake or follows instructions it found in a file or on a
page. They do not protect you from:

- **Reading.** No mode keeps an agent inside the project. It can read any file that you can.
- **What you allow.** `npm test` runs whatever the agent just wrote into the project. "Allow for session"
  covers all commands or all edits on most harnesses; the card says so.
- **Bypass.** Use it only where losing everything would be fine, such as in a container.

An HTML page rendered inline (via `show_media`, `/doc`, or the Herdr viewer) runs in an ephemeral Chromium profile with no network, except `show_media` in Bypass.

## Projects of other people

A project can bring its own agent configuration, such as `.claude/settings.json` with hooks or `.mcp.json`
with servers. These are commands that the harness runs by itself: Claude Code in every mode, Codex and Cursor
in Bypass. eixo asks once before it starts in such a project, unless you trusted it in Claude Code or already
used it in eixo. That holds for its git worktrees too. It does not ask again when the files change.

`eixo -p` does not ask, just as `claude -p` does not. Do not run it in a project that you do not trust.

eixo itself takes no hooks, rules, plugins or settings from a project.

## Hooks, plugins, rules and MCP servers

- **Hooks and commands of the bar** are shell commands from your settings, and run as you.
- **Plugins** are Lua without a sandbox: they can read and change your files, run commands and use the whole bridge.
  Installing one is like running a program: read it first.
- **Rules** are text for the agent. They ask it to do something and enforce nothing.
- **MCP servers** are programs that run as you. The modes cover their tools, not what the server does by
  itself.

An agent that may edit your configuration folder cannot activate new hooks, bar `run` commands, plugins, or looser permission settings until you restart eixo (and eixo treats its own config and data folders as protected in Edits mode). Still, look at any request to write there twice.

## Passwords and tokens

A password that you type into a secret card goes to the one command on the card. It does not go to the
model, the log, the history or a notification, and it is cut from the output of the command. The command
itself can do with it what it wants, so read it before you type. Another program that runs as you could show
a password prompt that looks the same.
