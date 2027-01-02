# Changelog

## Unreleased

[Watch the demo](README.md#eixo) to see agents build a tide clock, catch a bug and roll back a quick fix. The [recording scripts](scripts/video/README.md) run the real UI and daemon with scripted replies. No provider account is needed.

### Work across agents

- **See who needs you.** The [Agents panel](assets/screenshots/agents.png) puts active tasks first and counts running, blocked and idle agents. Scroll through a long team or click the header to collapse it to one line.
- **Get fewer false finishes.** The terminal waits to report “Done” while the lead agent is waiting for executor reports. It returns to idle when the last task stops. Executors get a reminder to wait for a teammate instead of repeatedly checking progress.
- **Pick up your setup.** Run `eixo` to start fresh with your last harness, model, effort, speed and team configuration. Run `eixo -c` to resume the conversation. Viewer and executor sessions leave your launch preferences alone.
- **Change the team in place.** In team mode, **Alt+M** and the model chip open the Team tab directly. Applying a single model switches back to solo work. The bar and pickers show resolved model names in place of “default”.

### Find a mistake and undo it

- **Ctrl+F** [highlights matches](assets/screenshots/handoff.png) in the conversation, marks them on the scrollbar and opens matching folded prompts, reports and tool output. Search also highlights matches in filtered lists, including models, settings and saved sessions.
- **`/rollback 1`** restores the workspace and conversation to before the last turn. Click a message and press **B** to choose an earlier turn. **`/rewind 1`** and **Return** still keep file edits.
- [Rollback asks twice](assets/screenshots/rollback.png) and defaults to **Cancel**. It can overwrite later edits, including yours, and remove new files. Git commits and the index stay intact. Outside files are opt-in, and eixo skips edits it can’t verify.
- Rollback checks the snapshot before changing history. It refuses unsafe restores when skipped files have moved or changed identity, or when changed Git ignore rules make deletions uncertain. Missing snapshots and unsupported daemons leave the conversation intact.
- Snapshot capture now yields between batches so other sessions stay responsive. Large workspaces can take longer to capture. [Benchmarks](docs/performance.md#file-rollback-capture-and-metadata-retention) cover the trade-off and [the quick reference](docs/guide.md#rollback-limits) explains how long snapshots last.

### Permissions and recovery

- The daemon checks the requested mode again after taking a snapshot. An interrupted or rejected capture leaves earlier snapshots and pending instructions intact.
- While a rewind is in progress, the daemon blocks new turns, resumes and further rewinds. Replaying a turn now gets a unique execution ID, even after repeated rollbacks.
- Switching a long conversation to Antigravity no longer loses its latest turns and your prompt. Antigravity cuts prompts at 192 KB, so eixo now compacts the conversation to fit and says so.
- When Cursor finishes summarizing without advancing its checkpoint, eixo rolls over to a fresh thread seeded with Cursor’s own summary instead of keeping the pre-compaction context.
- Antigravity subagent and swarm calls requesting the `"pro"` tier route directly to Gemini Neon (or Carbon) when available on the account, and the model picker simplifies Antigravity selection by removing the separate orchestrator sub-model fields.
- Esc quick-return now arms only on fresh user prompts, not continuations, `/continue`, wake turns or reconnects.
- Antigravity’s standalone network error message now triggers recovery. Quoting the same text in a reply leaves the turn complete.
- `auto_resume_max_retries` accepts 0–120 and still defaults to 3. Lowering the limit cancels pending retries over budget. Use `/settings auto_resume_max_retries off` to stop transient retries. Waiting for a known usage reset has a separate setting.

### Pi, OpenCode and local models

- Automatic titles in Pi and OpenCode stay with the active model’s provider, even if the model list is empty or stale. A local session won’t switch to a cloud provider just to name the conversation.
- Pi can ask questions and enforce Plan mode. Pi and OpenCode 2 honor lower compaction thresholds between turns.
- OpenCode 2 keeps your native configuration and skills alongside `customize-eixo`, reports when compaction finishes and shows delegation steps under `execute`. See [harness support](docs/architecture.md#harness-parity-and-local-models).

### Panes and previews

- Antigravity answers faster in conversations with large images, audio or video. It sends them again with every request, so eixo now gives it small copies at the detail its models can use, and only the section it asked for. Your files stay as they are. Turn it off with `/settings lean_agent_media off`. [Measurements](docs/performance.md#media-in-antigravity).
- Mermaid diagrams in the timeline, Markdown modal and Herdr viewer render with theme-aware multi-color styling.
- Audio and video modals can stream over Tailscale (or localhost) with a QR code via **w** (`[w Listen]` / `[w Watch]`). Herdr adds audio playback, waveform scrubbing and display-awake checks before routing previews to a remote peer.
- Auto theme mode probes live terminal colors and improves light-theme contrast. Mouse selections copy automatically by default (`/settings auto_copy_on_selection`).
- `eixo --setup=herdr` adds a launcher entry alongside your existing programs. Click an agent to open or park its side pane. `/team view` and `/team ask` respect open panes.
- Herdr can open media on the connected machine viewing the terminal. The viewer refreshes without flashing old images, reports native open failures and gives downloads a fresh timestamp.
- Failed pane launches and session resets clear stale hooks. A failed attempt to reopen an existing pane preserves the original.
- The panel sizes itself. You can remove `max_visible_bg_tasks` from older settings files. `eixo customize check` prints a note and leaves the file alone.

### Testing and installation

- Daemon startup now discovers Node.js 26+ across `EIXO_NODE`, `PATH`, Homebrew and version managers (`mise`, `nvm`, `fnm`, `asdf`, `volta`, `nodenv`, `n`, `proto`), avoiding project-local older shims.
- CI builds and tests the app on Linux and macOS. It checks clean installs and verifies that upgrades preserve settings, custom themes and unrelated binaries. CI calls no models.
- The live test runner supports Pi and OpenCode with `--model`. It retries only rate limits, keeps the requested model and effort, and records each attempt. `--retries 0` disables retries.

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
