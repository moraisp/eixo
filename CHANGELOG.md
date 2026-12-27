# Changelog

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
