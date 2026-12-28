# Changelog

## Unreleased

### File rollback

- Added `/rollback [n]` and Message Actions → **Rollback files & conversation** (`B`) to restore a pre-turn workspace snapshot alongside rolling back conversation turns, while `/rewind` (`/undo`) and **Return** remain context-only.
- Rollback uses a two-step confirmation modal with Cancel as the safe default and an optional per-operation toggle for recoverable outside-repo files (off by default). Older daemons that do not support `session.rollback` fail closed without falling back.
- In git repositories, pre-turn dirty, staged, untracked, and deleted files are snapshotted (bounded at 10 MiB/file, 50 MiB/turn, 150 MiB/session, 64 turns) and clean tracked files are restored via read-only git commands without running `git reset`, `git clean`, or `git checkout`. Non-git folders use bounded snapshots (up to 2,000 files, skipping `/` and `$HOME`).
- Added a concurrency guard during rewinds/rollbacks and per-open run nonces so reopened sessions never collide on attempt IDs.

### Startup, model & team pickers

- Bare interactive `eixo` remembers and restores the last-used harness, model, effort, speed, orchestrator configuration, and team mode (`last_config.json` in the data directory), falling back to the first installed harness if unavailable.
- Removed placeholder `"default"` model labels from the bottom bar, viewer header, status, context, cards, and pickers in favor of resolved concrete models.
- Opening `/model` (`Alt+M`) or clicking the model chip opens the Team tab directly when team mode is on. Choosing a model in the Model tab leaves team mode cleanly, and applying the Team tab enables team mode.

### Search & modal highlighting

- Timeline Find (`Ctrl+F`) now highlights all matching occurrences inline across styled spans and Unicode text, distinguishes the active match from other matches, marks match positions on the scrollbar minimap, auto-scrolls to the active match, and expands matching collapsed prompts, team reports, or tool outputs.
- Added live query-match highlighting across filterable modals (Harness, Model, Team, Help, MCP, Resume, Rules, Settings, Skills, and Turn Jump).

### Pi, OpenCode 2 & local models

- **Pi:** added built-in `ask_user` support, supervised Plan mode enforcement (refusing file edits and prompting on commands), and explicit lower compaction-threshold handling between turns.
- **OpenCode 2:** mirrored `~/.config/opencode` into `OPENCODE_CONFIG_DIR` via symlinks while merging `customize-eixo` into `skills/`, added explicit compaction-threshold triggers between turns and RPC compact completion handling, and recorded team delegation steps under OpenCode's `execute` tool.
- **Local & multi-provider models:** automatic title-model selection stays within the active model's `provider/` prefix so local sessions (such as `omarchy-local/*` or `ollama/*`) never send prompts to remote providers.
- Added `--retries <n>` with escalating effort (`low → medium → high`) and Pi/OpenCode 2 coverage to the live E2E suite.

### Herdr integration

- `eixo --setup=herdr` now adds an `eixo` launcher entry to Herdr's `programs.json` dropdown while preserving existing entries.
- Clicking a subagent in Herdr toggles its side pane between open and parked (`terminal.keep` / `terminal.park`), recovers live child terminals if needed, and reports `open`/`closed` on stdout so eixo highlights subagents with an open side pane in the bar.
- Fixed `eixo_viewer` live request updates during render and stale already-acked snapshots flashing old images on reopen, and recognized `herdr` in Kitty graphics terminal detection.

See [architecture](docs/architecture.md#harness-parity-and-local-models), [permissions](docs/permissions.md), and [customization](docs/customization.md) for details.

## 0.1.1 (2026-12-27)

### Permissions

- If you submit a prompt while changing permission modes, eixo waits for confirmation. If the change fails, the connection drops, or you select another mode, the prompt stays unsent and the composer recovers your draft and attachments.
- The daemon checks the expected permission mode again before sending the prompt, including when global bypass changes.
- Headless runs with an explicit mode such as `--plan` or `--ask` stop if the session has a conflicting mode. If an older daemon cannot enforce the requested mode, restart the daemon and try again.

### Session history

- Only one terminal can write a session at a time. Opening a busy session with `--resume` or `-c` starts a read-only viewer. Interactive `/resume` and headless `--team -p` refuse to take over a busy session.
- Older turns stay in memory until saved. If earlier turns are missing on disk, eixo refuses to overwrite the transcript. Session switches and reloads stop if saving fails.
- If saving fails on exit, eixo tries to write a private recovery copy and prints its location. Headless `--team -p` also returns a nonzero exit code so scripts can detect the failure.

See [permissions](docs/permissions.md) and [session recovery](docs/architecture.md#session-ownership-and-recovery) for details.
