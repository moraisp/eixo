# Architecture

eixo has two parts: a terminal UI in Rust, one process per terminal, and a daemon in Node.js that all of them share.
The daemon runs the harnesses through the provider layer of [T3 Code](https://github.com/pingdotgg/t3code), which we
call *upstream*.

```mermaid
flowchart LR
    T1["eixo (Rust)"] & T2["eixo (Rust)"] & T3["eixo --view (Rust)"] -->|"JSON lines, Unix socket"| D
    subgraph D["daemon (Node.js), one per user"]
        B["bridge/src: sessions, permissions,<br>rules, media, secrets"] --> U["vendor/t3code:<br>provider drivers, unmodified"]
    end
    U --> C["Claude Code"] & X["Codex"] & A["Antigravity"] & S["Cursor"] & O["others"]
```

## Why it is split this way

- **The drivers are upstream's.** Each harness has its own protocol, and all of them change often. T3 Code keeps up with
  them, so we use its drivers instead of writing our own. They need Node.js.
- **The UI is Rust.** It starts at once, uses little memory per terminal, and draws without waiting for Node.js.
- **One daemon for all terminals.** A Node.js process per terminal would cost far more memory than the UI itself.
- **Upstream stays unmodified.** `vendor/t3code` is a checkout of a pinned commit. What we need differently is done
  from outside: through the services that the drivers ask for (`hostLayer.ts`, `tuiProviderHost.ts`), around the clients
  they start (`claudePermissions.ts`, `harnessConfig.ts`), or by patching single expressions while a file loads
  (`tuiInstructionHooks.ts`). Tests run these patches on the real files, so an update that breaks one is noticed.

We load only upstream's provider drivers and a few helpers, not its server, database, web app or orchestration.

## The TUI

`src/main.rs` reads the options. `src/tui/mod.rs` has the loop: it waits for keys, events of the daemon, results of our
own tasks and timers, changes `AppState`, and draws only if something changed.

- `src/state/` is data, `src/ui/` draws it, `src/tui/` changes it.
- `src/team/` and `src/plugins/` know nothing of the terminal.
- `src/bridge/client.rs` connects to the daemon and starts it if there is none. A lock file keeps two terminals from
  starting two.

Our own state lives in files, so a session does not depend on the harness to be shown again. The harness still has its
own record of the conversation and resumes from that.

### Session ownership and recovery

Each writable session holds an exclusive `flock` lease (`<id>.lock` in the sessions folder) for as long as the terminal
owns it and any queued background saves remain in flight.

- Opening an already-owned session with `--resume` or `-c` attaches in read-only viewer mode (the same as `--view <id>`),
  and interactive `/resume` refuses to take over an open session. Run `/fork` in the owning terminal to branch from an
  active session. When the owner exits, switches away, or crashes, the kernel releases the lease so another terminal can
  acquire it and reload the latest history.
- Older turns are evicted from memory only after their write is confirmed durable on disk, and saves reject a missing or
  truncated hidden prefix before replacing the transcript. Session switches (`/new`, `/resume`, `/fork`, `/harness`) and
  `/reload` flush and save synchronously first, refusing to proceed if saving fails. If a shutdown save fails, eixo
  writes a capped JSON recovery copy atomically inside a fresh private `0700` directory under `recovery/` in the
  sessions folder (or a fresh private `0700` directory in the system temp folder if that fails) and prints its path on
  exit.

## The daemon

`bridge/src/daemon.ts` listens on a socket that only the user can open, takes requests such as `turn.start`, and sends
events such as `assistant.delta` to the terminals that opened the session. `bridge/src/bridge.ts` has the sessions.

- A driver is initialized when a harness is first used.
- An idle harness process ends after a while: 2 minutes for most, 8 for Codex, 30 for Antigravity, Pi and harnesses that
  cannot resume. The next prompt starts it again and resumes the conversation. Work in the background and prepared
  compactions keep it open.
- A session that no terminal shows is closed after 10 seconds. The daemon itself ends 2 minutes after the last terminal.

## The way of a prompt

1. `turns.rs` puts the prompt into the timeline and sends `turn.start` with text, attachments, model and mode.
2. The bridge starts or wakes the harness, if the first key of the prompt has not done so already
   (`session.warm`). It applies what eixo sets for every harness: the permission mode, the rules of the session, the
   MCP servers, and the limits for compaction. Each goes into the harness's own configuration.
3. The driver translates what the harness does into upstream's events. The bridge shortens them for display
   (`presenter.ts`): a tool call comes without its output, which the TUI asks for when you open the row.
4. A request for permission goes through `permissionPolicy.ts`, and to the TUI if you have to decide.
5. When the turn ends, the TUI writes it to the history, in a thread of its own.

If the harness does not have the conversation (after a switch, or a fork or rewind that it cannot do itself), the TUI
writes it out (`transcript.rs`), and it goes along with the next prompt. `handoff.ts` has the older part summed up only
if the new model cannot hold all of it.

### File rollback (`/rollback` and Message Actions → Rollback)

`/rewind` (`/undo`) and Message Actions → **Return** only trim conversation context and leave workspace files untouched.
`/rollback [n]` and Message Actions → **Rollback files & conversation** open a two-step confirmation (review with an
optional **Include recoverable files outside repo** toggle, off by default, followed by an explicit destructive
confirmation) and send `session.rollback` with `includeOutsideRepo` (failing closed on older daemons with no fallback).

Because none of the vendored provider drivers perform safe per-turn file rollback in `rollbackThread`, the bridge keeps
a bounded per-turn workspace snapshot store (`bridge/src/fileRollback.ts`):

- **Workspace snapshot scope:** restoration rolls the workspace back to the pre-turn snapshot. Any uncommitted edits made
  by the user or other sessions since the target turn can also be lost, and new files created since then will be removed.
  Git index and commits (`HEAD`) are unaffected (it never runs `git reset`, `git clean`, or `git checkout`).
- **Git repositories:** snapshots dirty, staged, untracked, and deleted files in bounded async batches before each turn
  (capped at 10 MiB/file, 50 MiB/turn, 150 MiB/session deduplicated blobs, 20,000 entries/turn, 50,000 retained metadata
  entries across up to 64 turns) and restores clean tracked files from pre-turn `HEAD` using read-only git commands.
  When retained metadata exceeds 50,000 entries, the oldest snapshots are evicted (keeping at least the newest turn);
  if a single capture exceeds the per-turn entry cap it is recorded as `unavailable` (failing preflight closed rather
  than dropping files). Pre-turn uncommitted edits and untouched ignored files are preserved. If `HEAD` moved during
  rolled-back turns, working-tree files are still restored and the status message notes that `git reset` was not run.
- **Non-git folders:** takes a bounded async workspace snapshot (up to 2,000 files, skipping `.git`, `node_modules`,
  `target`, `.venv`, `dist`, `build`, etc., subject to the same session-wide 50,000-entry eviction budget) and refuses
  full capture on `/` or the home directory (or when caps are exceeded).
- **Outside-repo files (`includeOutsideRepo`, default off):** never scans the filesystem broadly; only restores tracked
  outside-repo edits captured via pre-edit hooks (Cursor, Antigravity, Claude `canUseTool`) or unambiguous `file_change`
  inverses. At application time, pre-edit snapshots and created-file records verify the expected post-edit content
  fingerprint captured when the completed `file_change` item was observed, while exact-replace and unified-diff records
  use strict inverse matching against the current file contents. Unobserved shell or external edits outside the repo may
  go unreported and unrecovered; observed edits whose post-edit fingerprint was not captured, whose file was
  independently modified afterward, or whose inverse match is ambiguous are skipped, preserved on disk, and reported in
  the daemon's warning.
- **Limits, preflight safety & partial failures:** before rewinding the conversation, `session.rollback` runs workspace
  preflight checks and fails closed (`ok: false`, leaving both conversation and files untouched) when a snapshot is
  missing (earlier/resumed daemon session or evicted past 64 turns), when the workspace or Git root identity changed,
  when any pre-turn skipped file (over 10 MiB, memory budget, or special/unreadable entry) is missing or replaced on
  disk (preventing overwrites or deletions of a renamed copy), or when external Git ignore rules (`.git/info/exclude` or
  `core.excludesFile`) changed and rollback would delete untracked files. Stationary skipped files still allow ordinary
  restores of other files while reporting an incomplete rollback warning. Busy or closing sessions are also refused. If
  the conversation was already rewound and file restoration partially failed or skipped ambiguous files (`filesOk: false`),
  the TUI updates the conversation and surfaces the daemon's warning first.

A prompt that starts with `//` goes to the harness as its own command, without anything added.

## Harness parity and local models

eixo proxies each harness's native capabilities through unmodified `vendor/t3code` drivers and adds lightweight
bridge fallbacks only where a harness lacks a core primitive (such as `ask_user` and supervised Plan enforcement on
Pi, or explicit lower compaction thresholds on Pi and OpenCode 2). Capabilities that belong to the harness itself
or require cloud APIs are intentionally left unsupported rather than reinvented:

- **Pi:**
  - *Subagents:* no built-in subagent tool; upstream bridges subagents only when the user installs the third-party
    `pi-subagents` extension. Use `/team` for delegation otherwise.
  - *External MCP servers:* upstream `provider-pi` only injects eixo's own `t3-code` MCP endpoint (`show_media`,
    `run_with_secret`, `ask_user`, team tools), not external servers from `~/.config/eixo/mcp.json`. Configure
    additional MCP servers natively with `pi mcp`.
  - *Todos & background tasks:* Pi exposes neither native todo lists nor background-task tracking.
  - *Compaction floor:* Pi retains its last `keepRecentTokens` (default 20,000 estimated tokens at ~4 chars/token)
    verbatim and rejects `/compact` with `"Nothing to compact (session too small)"` until earlier history sits
    before that cut point.
  - *Extension-defined models & title generation:* upstream `PiTextGeneration` runs `pi --no-extensions`, so models
    registered only via `~/.pi/agent/extensions/*.ts` (such as Omarchy's `omarchy-local/*`) fall back to heuristic
    titles unless also defined in `~/.pi/agent/models.json`.
- **OpenCode 2:**
  - *Dynamic MCP injection:* upstream `OpenCode2ProviderCapabilities` marks `supportsMcpTools: false`; static MCP
    servers and custom providers in `~/.config/opencode/opencode.json` remain available via eixo's mirrored
    `OPENCODE_CONFIG_DIR`.
  - *Todos:* OpenCode 2.6+ does not expose a todo/task-list tool to sessions.
  - *Compaction:* default `auto` leaves OpenCode 2's native background compaction untouched; an explicit user
    threshold triggers `/compact` between turns.
- **Local models (Pi, OpenCode, Ollama, `omarchy-local`):**
  - *Quota / spend limits:* built-in `/usage` quota limits only query official cloud APIs (Antigravity, Codex,
    Claude, Cursor) and report `unsupported` for Pi and local providers.
  - *Single-GPU concurrency & small-model limits:* single-slot local servers (e.g., `llama-server --parallel 1`)
    serialize concurrent turns (background helpers, parallel teammates), and smaller local models may occasionally
    skip steps in multi-tool prompts or ignore mid-turn steers. Heuristic titles (`title_generation_mode: "heuristic"`)
    and low concurrency are recommended.

## Hot reload

Both halves notice a new build and restart when nothing runs, without losing the session.

- **TUI:** when `target/release/eixo` changes, it saves its state, starts the new binary in its place, and goes on.
- **Daemon:** when a file directly in `bridge/src/` changes, it ends, and the terminals start a new one. So keep that
  folder flat.

A turn, a waiting request or a busy team holds a reload off. `/reload` does it at once, and `--no-hot-reload` or
`EIXO_HOT_RELOAD=0` switches it off.

## Where files are

| What | Linux | Variable |
| --- | --- | --- |
| Settings, themes, plugins, rules | `~/.config/eixo/` | `EIXO_CONFIG_DIR` |
| Sessions, logs, worktrees of executors, what harnesses need | `~/.local/share/eixo/` | `EIXO_DATA_DIR` |
| Compiled code of the daemon | `~/.cache/eixo/` | `EIXO_CACHE_DIR` |
| Socket | `$XDG_RUNTIME_DIR/eixo.sock`, or `/tmp/eixo-<uid>/eixo.sock` | `EIXO_SOCKET` |
| Converted images and video frames | `/tmp/eixo-media-<uid>/` | |

On macOS, settings and data are in `~/Library/Application Support/eixo/` and the cache in `~/Library/Caches/eixo/`. With
all four variables set to fresh folders, a second eixo runs beside the first and shares nothing with it. The path of
the socket has to be short (the system allows about 100 characters).

The daemon's log is `logs/daemon.log` in the data folder.

## What the terminal is told

`src/ui/terminal_proto.rs` uses open escape sequences, so terminals and multiplexers can show what eixo does without
knowing it: the title (OSC 0 and 2), the folder (OSC 7), progress (OSC 9;4), notifications while the terminal is not in
focus (OSC 99, 777 or 9), the state of the session and its harness (OSC 7501), and the command that brings the session
back (OSC 7577). Images use the graphics protocol of Kitty.
