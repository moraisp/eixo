# Rules

Standing instructions that eixo gives to the agents it starts, on all harnesses or on some. `/rules` lists them and
switches them on and off. How to write one is also in `skills/customize-eixo/SKILL.md`, for agents.

- **Only for eixo.** Nothing is written to the configuration of a harness.
- **The strongest channel each harness has.** The prompt is used only where there is nothing better.
- **Nothing is dropped silently.** A rule that does not go out says so in `/rules` and in a toast.
- **Rules ask, they do not enforce.** Permissions do that.

## Files

```
~/.config/eixo/rules/<id>.md    one rule each
~/.config/eixo/rules.json       what is off, and which files were seen
```

The id is the file name: `[a-z0-9_-]`, at most 64 characters. The frontmatter is optional, and so is every key in it:

```markdown
---
description: One line for /rules
harnesses: all                     # or a list: claude, codex, agy, cursor, opencode, pi
sessions: interactive, executors   # the default; `print` adds `eixo -p`
order: 100                         # lower goes first
---
Text of the rule
```

- On and off is only in `rules.json`, so there are not two answers to whether a rule is on.
- A rule with an error (a bad id, an unknown key or harness, no text, over 256 KB, the name of a built-in rule) is listed
  with the reason and does not go out. It never stops a session.
- If `rules.json` is broken, no rule counts as off, a toast says so, and the file is not overwritten.
- **A new or changed file is announced** with a toast. An agent can write to this folder, and what it writes is an
  instruction in every later session. The toast is a notice, not a barrier.

## Which sessions

| Session | Rules with |
| --- | --- |
| In a terminal | `interactive` |
| Executor of a team | `executors` |
| `eixo -p`, also with `--team` | `print` |
| The one that sums up a conversation for another harness | none |

Executors get your rules by default, as they do most of the work. `-p` stays clean unless a rule asks for it. What the
subagents of a harness get is up to that harness.

## When a change counts

A session takes its rules when its harness opens for the first time, and keeps them. So the prompt cache holds, also when
an idle harness sleeps and opens again. A change counts from the next `/new`, or after a switch of the harness. A fork
has the rules of its source.

When a session is resumed, the rules are read again. Claude is the exception: it records the system prompt of a
conversation and uses the record until the conversation is compacted. That is its own way to protect the cache, so we
leave it and say it in `/rules`. Its summary may even quote an old rule. `/new` is the sure way.

## How they reach the harness

`bridge/src/ruleManager.ts` builds one block, `<eixo_rules>`, with a heading for each rule.

| Harness | Channel | After a compaction |
| --- | --- | --- |
| Claude | System prompt (`systemPrompt.append`) | stays |
| Codex | Developer context (`additionalContext` of each turn) | stays |
| Antigravity | System prompt; with the prompt on versions that cannot | stays |
| Pi | `--append-system-prompt`, as a file | not tested |
| OpenCode | Context entry or `system`, by version | not tested |
| Cursor, ACP agents | With the prompt | sent again |

- Where the text goes with the prompt, `buildRuntimeInstructions` adds it. The adapters call that again after a compaction,
  a rewind or a failed start, so the bridge keeps no flags for it. The block says that it replaces earlier ones.
- **Codex** cuts an entry at 4,000 bytes without a word and sorts entries by name. So rules are packed into numbered
  entries, and a longer rule is split at line breaks. All Codex sessions share one process, so the session is found by
  its native id.
- **Antigravity** is patched while the upstream adapter loads (`tuiInstructionHooks.ts`). A patch that no longer matches
  would lose the rules without a trace, so a test runs it on the real file.

## Size

`rules_max_bytes` limits the whole block: 12,000 bytes by default, about 3,000 tokens. Rules are taken by `order`, then by
id. One that no longer fits is left out as a whole and marked `over budget`; smaller ones after it still go in.

## Built-in rules

They can be switched off, but not edited, and count only in interactive sessions. A note for agents belongs here, never
in front of the first prompt. A test compares these texts with `ruleManager.ts`.

**`show_media`**, if the terminal shows images:

> Inline terminal media is enabled in eixo. Whenever you produce, inspect, compare, or are asked to show visual artifacts (images, screenshots, before/after diffs, Mermaid diagrams, charts, PDFs, HTML snapshots, video, or audio), call the tool `show_media` (its name can have a prefix, and it may have to be loaded first) and paste its single returned `⟦media:<id>⟧` line verbatim on its own line outside code fences rather than only describing results in text. Direct `![caption](/abs/path)` embeds and fenced `mermaid` blocks also render inline.

**`agent_spawning`**:

> When opening or spawning other coding agents (for example via team skills, hooks, or terminal commands), ALWAYS launch `eixo` itself instead of raw provider CLIs (`claude`, `codex`, `cursor-agent`, `agy`, `pi`) or harness-specific wrappers/templates — unless the user explicitly asks not to use `eixo` or explicitly names another CLI.
> Launch interactive teammates with `eixo [--cursor|--claude|--codex|--agy|--pi|--opencode] [-m <model>] [--low|--medium|--high|--xhigh|--max] "<brief>"` (never `-p`, which runs one-shot headless print mode).
> This does not apply to subagents: start those with your own built-in subagent tool. If you have a `delegate` tool, use that instead of both.

**`customize_eixo`**, if the skill is not switched off:

> When the user wants to change eixo itself (bottom bar, colors, shortcuts, plugins, own commands), first read `<path of the skill>`.

`agent_spawning` stays while a team is on, as the rules of a session do not change. Its text tells the agent to use
`delegate` if there is one.

## Left out

- **Rules of a project.** They would need to be trusted first.
- **Listing `AGENTS.md`, `CLAUDE.md` and the like.** Which harness reads which file cannot be told from the names, and a
  list that guesses would be wrong when it matters.
- **`eixo customize check` for rules.** The parser is in the bridge, the check in Rust. `/rules` shows the errors.
