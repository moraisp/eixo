# What agents get: rules, skills, MCP servers

These show what there is for the current folder, and what is off. They ask the daemon, so a sandbox may keep an agent from
running them; then ask for approval, or the user looks into `/rules`, `/skills` or `/mcp`.

```
eixo customize list rules
eixo customize list skills
eixo customize list mcp
```

Each of these costs tokens in every session: a rule its whole text, a skill its name and description, an MCP server the
descriptions of its tools. A change counts from the next `/new`.

## Rules

A rule is a standing instruction that eixo gives to every agent it starts: a file `rules/<id>.md` with one set of
instructions in it. The text is enough:

```markdown
---
description: One line for /rules
harnesses: claude, codex
sessions: interactive, executors
order: 100
---
Answer in Portuguese. Keep code and commit messages in English.
```

- The id has only `a-z`, `0-9`, `_` and `-`, 64 at most, and is not the name of a built-in rule.
- The part between the `---` lines may be missing, and so may each key. `harnesses` is `all` by default. `sessions` is
  `interactive, executors` by default, and `print` adds `eixo -p`. A lower `order` goes first.
- With any other key, harness or value the rule does not go out. `eixo customize list rules` says so, and why.
- Keep it short. All rules together may have `rules_max_bytes`; one that no longer fits is left out.
- A session keeps the rules of its first prompt. When it is resumed they are read again, on Claude only after `/compact`.
- `rules.json` has which are off: `{ "off": ["<id>"] }`. The built-in ones can only be switched off. `/rules` does it with `Space`.
- For one project only, use the file that the harness reads there, such as `AGENTS.md` or `CLAUDE.md`.

## Skills

eixo lists the skills in the folders of all harnesses, of the user and of the project. `/skill:<name>` runs one on any
harness, also if that harness does not know it.

**Switch off.** `skills.json` has the names, for everywhere or for one folder. Keep what is there:

```json
{ "disabledGlobal": ["docx"], "disabledByProject": { "/home/you/project": ["deploy"] } }
```

Claude, Codex and OpenCode then leave the skill out. Cursor, Antigravity and Pi have no such switch: there it has to leave
the folder that they read.

**Clean up.** `eixo customize list skills` has for each one how often it ran, the last time, where it is, whether there are
copies, and the file. Suggest a list, and let the user decide before you change anything:

1. *Not used in months*, or never: switch it off. That can be undone. A skill can also be new, or run by itself in a way
   that is not counted, so say what you go by.
2. *Copies*: merge them into `~/.agents/skills` with links from the other folders. `m` in `/skills` does it for one, `M` for
   all, and `auto_dedup_skills` by itself. If they differ, compare them first and ask which one stays.
3. *Off, and not found*: the skill is gone. Take the name out of `skills.json`.
4. *Update available*: `u` in `/skills`. `c` looks for updates.
5. *Delete* only what the user names. `d` in `/skills` shows first what goes, links too. Do not delete in folders that
   something else fills: plugins and `synced` of Claude, `/usr/share`, or what a package manager put there.

In `/skills`, `Space` switches a skill on and off, `E` only for this folder, `s` sorts and `/` searches.

**A new skill for all harnesses** is a folder `~/.agents/skills/<name>/` with a `SKILL.md`, which starts with `name` and
`description` between `---` lines. Codex, Cursor and OpenCode read that folder. Link it into the folders of the others:
`~/.claude/skills`, `~/.gemini/config/skills` (Antigravity), `~/.pi/agent/skills`.

## MCP servers

Each harness has servers in its own configuration, such as `claude mcp add` or `~/.codex/config.toml`, and eixo passes them on
to the other harnesses too. `mcp.json` in eixo's folder is on top of that:

```json
{
  "mcpServers": {
    "docs": { "command": "npx", "args": ["-y", "some-docs-server"], "env": { "MODE": "read" } },
    "tickets": { "url": "https://example.com/mcp", "deferred": true },
    "one-of-claude": { "enabled": false }
  }
}
```

- A server with a `command` or a `url` is there on all harnesses. With only `enabled` or `deferred`, the entry changes one that
  a harness brings, by its name.
- `deferred` keeps the tools of a server out of the context until the agent looks for them. Good for servers with many.
- Keys belong into the environment, not into this file, if the server can read them from there.
- `/mcp` switches them with `Space`, and `deferred` with `Tab`.
