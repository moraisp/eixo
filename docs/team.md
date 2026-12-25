# Team

One **orchestrator**, the session you type in, plans, decides, delegates and reviews. **Executors** search, edit, run
commands and test. An executor is a full session on any harness, also the orchestrator's own.

This is the one thing that eixo builds itself although some harnesses have subagents. Theirs run only on their own
models; a team mixes harnesses, and you can watch, steer and stop each executor.

Three tools and a short role text are the whole interface. A session without a team pays nothing for it.

## Using it

- `/team` (opens the Team tab), `/team on`, `/team off`, `eixo --team`, or the Team tab of the picker (`Alt+M`, then `Tab`), which also sets the harness, model and
  effort of executors.
- `/team view <executor>`, `/team steer|ask <executor> <text>`, `/team stop|close <executor>`, `/team stop|close all`.
- A click on an executor above the composer opens its conversation, and `Esc` returns. With `subagent_hook` it opens in a
  pane of your terminal multiplexer instead, which runs `eixo --view <session>`.
- `Esc` stops only the orchestrator, and holds reports back until your next prompt.
- `eixo -p "…" --team`, or `--executor harness[/model[:effort]]`, works without a terminal. Nobody can approve there, so
  requests are denied and reported.

## How it is built

The team lives in the orchestrator's process, not in the daemon.

```
 eixo, the orchestrator                      eixo --view, a pane
   src/team/: executors, reports, limits       reads the history file, then follows live
   one AppState for each executor                      │
        │ session.create, turn.start, …                │ session.attach, read-only
        │ client_tool.call ⇄ client_tool.result        │
 ┌──────┴──────────────────────────────────────────────┴──┐
 │ daemon: passes the calls of the team's tools to the     │
 │ terminal that offered them. It knows nothing of teams.  │
 └─────────────────────────────────────────────────────────┘
```

- **An executor is a second `AppState`**, fed by the same events as a session on screen. So it has turns, tool rows, usage
  and a history without code of its own. It gets only the events of its own session.
- **Its history** is `<executor>.jsonl`, but not in the index of sessions, so executors do not push out real ones. The
  team is saved in `<session>.team.json`, and comes back with `--resume`, `-c` and after a reload.
- **A viewer does not own a session.** Closing its pane changes nothing, and it sends no notifications.
- **Closing the orchestrator closes its executors.** eixo asks first if one is at work.

| Code | What |
| --- | --- |
| `src/team/mod.rs` | State and limits |
| `src/team/tools.rs` | Tools, checks of their arguments, role texts |
| `src/team/report.rs`, `worktree.rs`, `saved.rs` | Reports, own copies of the repository, the saved team |
| `src/tui/workers.rs` | Runs executors, answers calls, wakes the orchestrator |
| `src/tui/peers.rs` | What executors see of each other |
| `src/tui/team.rs`, `headless.rs`, `viewer.rs` | `/team` and the Team tab, `-p --team`, `--view` |

## Tools of the orchestrator

All answers come from what eixo recorded, so looking at an executor costs it nothing.

- **`delegate`** starts one executor for each task. `context` is written once for all of them. `model` picks another
  harness or model for a task. `access: "read"` takes the edit tools away on Claude, tells others to change no files, and
  notes an edit in the report. It is not plan mode, in which executors write plans instead of answers.
  `isolation: "worktree"` gives a copy of the repository, with your uncommitted changes.
- **`message`** sends the next task (`send`), changes the running one (`steer`), asks something in between (`ask`), or
  answers a question (`answer`).
- **`workers`** has `list`, `read`, `log`, `diff`, `apply`, `stop` and `close`. `apply` merges a worktree file by file into
  your folder and leaves your index alone. `close` refuses to drop unmerged work without `force`.

They carry `anthropic/alwaysLoad`, or Claude would first have to search for them, and `readOnlyHint`, or its plan mode
would block them. The limits of plan mode are kept in Rust.

## Reports

`delegate` and `message` hold their answer for up to `team_inline_wait_secs`, which stays below the timeouts of MCP
clients. Most tasks end in that time, and the orchestrator saves a turn. Otherwise it ends its turn and is woken when all
executors are done (`team_wake`), or at once by a failure or a question.

```
[exec-1 done · codex/gpt-6-luna:low · 1m12s · context 41%]
<the last message of the executor>
edited: src/a.rs, src/b.rs
commands: cargo test → 0
```

Files and exit codes are recorded, not claimed. A `note:` says what the orchestrator cannot know: that you steered an
executor or denied it something, that two executors edited the same file, who wrote to whom.

A finished turn is not a finished task. An executor counts as done when no turn, command in the background or retry is
left. If it runs into a usage limit, it is reported with the time of the reset and not resumed, so that the task can go to
another harness.

## Executors among themselves

Without knowing of each other, one tries to fix the test that another is just breaking. So they have one tool, `peers`:
`look` (what the others do, edited and ran), `tell` and `wait`. Small models do not look by themselves, so eixo tells them
at the start who else is at work, and when a command fails or they edit a file of another. `team_peer_messages` limits
endless talk, and 0 takes all of it away.

## Permissions

An executor may never do more than its orchestrator, and follows when the mode changes. What it asks comes to you as a card
with its name; the orchestrator's model takes no part. Its questions go to the orchestrator.

## Cost

What counts is how often the orchestrator is called, as each call reads its whole context. Hence one message for all
reports, no polling, reports with a limit (`team_report_max_chars`), and fixes sent to the same executor. On Claude,
executors start with the tools for files, commands and the web only (`team_worker_tools`, `leanHarness.ts`), and without
skills and MCP servers, which makes their first request several times smaller. Measurements are in
[performance.md](performance.md).

The settings all start with `team_` and are described in `/settings`.

## Left out

- **Executors that start executors.** Cost and control get hard to follow.
- **Several named executors**, as one for search and one for review. `delegate` can name a model for each task.
- **Choosing the model by itself**, and **detecting stuck executors**: a long build and a hung command look the same. The
  row shows the time, and you decide.
