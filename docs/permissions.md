# Permissions, questions and secrets

How eixo decides what an agent may do, how it asks you, and how a password gets to a command
without the agent seeing it. The code is the reference; this says why it is the way it is.

## Modes

One set of modes for every harness. Shift+Tab cycles through them. The current mode appears in
the lower right corner of the composer. Click it or type `/mode` to open the list.

| Mode | What the agent may do |
| --- | --- |
| Plan | Read. Edits are refused; commands that are not clearly read-only ask. |
| Ask | Asks before commands and edits. The default for new sessions. |
| Edits | Edits inside the project run, except to files that git, a shell or an agent runs by itself (`PROTECTED_NAMES`); everything else asks. |
| Auto | The harness's own reviewer decides, and asks when unsure. |
| Bypass | Nothing asks, except the harness's own safety checks. |

- **On the wire** a mode is upstream's pair: `interactionMode: "plan"` is Plan, otherwise `runtimeMode` is
  `approval-required`, `auto-accept-edits`, `auto` or `full-access`. In Plan, `runtimeMode` keeps the
  mode to go back to.
- **New sessions**, also those of `/new`, start in the mode that `/settings` has as "Default
  permission mode". A harness that lacks it takes the next stricter one. Shift+Tab changes only the
  open session, and a resumed session keeps its own mode.
- **Bypass for all** (`/bypass`, or the last row of the list) lifts every mode but Plan in all
  sessions. It is state of the daemon: every terminal shows `BYPASS ALL`, and it ends when the last
  terminal closes. Only the setting `permission_bypass_all` outlives that, and it warns at each start.
- **A change counts** once Shift+Tab has rested for `mode_switch_debounce_ms`, so going past Bypass
  approves nothing. A prompt waits for the bridge to confirm the change before it. If the change is
  refused, disconnected or superseded, the prompt is not sent and the draft and attachments return
  to the composer. Each `turn.start` also carries the expected effective mode so the daemon refuses
  a mismatched turn before sending the prompt to any provider (including changes from global bypass).
- **During a turn** Bypass holds at once and accepts what waits, but not questions, secrets or safety
  checks. The others hold from the next turn on (the bar says `→ Ask next turn`), except for Cursor,
  whose hook asks us each time.
- **"Allow for session"** ends when the mode changes. On Claude it covers that command, on the others
  all commands or all edits, and the card says so. The bridge remembers it (`grantFor`), as a harness
  forgets it when its idle process is closed, and Codex keeps it from its subagents. The next safety
  check asks all the same.
- **Subagents of a harness** have the mode of their session and what was allowed for it. Their requests
  and passwords come as cards of that session.
- **Executors of a team** have the mode of the orchestrator, also when it changes. Their requests and
  passwords go straight to you, on a card with the executor's name. The orchestrator's model takes no
  part, so waiting costs no tokens. It only reads a `note:` on what you denied. "Allow for session"
  counts for that one executor.
- **The agent is told** the mode in one `<permission_mode>` line, when it is not the one it was told
  last. A headless prompt goes out as it is, unless the mode is Plan.

## Harnesses

`bridge/src/permissionPolicy.ts` has the rules, and every request goes through it before it reaches
the screen.

- **Claude:** its own modes. Upstream declines the `rm` commands that Claude flags in bypass by itself,
  going by the words of the reason. `claudePermissions.ts` sits on the query runner that the bridge
  supplies and rewords the reason, so the request reaches you. It also turns off
  `useAutoModeDuringPlan`, with which Claude approves commands in Plan by itself. `vendor/` stays as
  it is.
- **Codex:** its own approval and sandbox policies. Bypass spells out the policy that upstream uses anyway;
  then upstream stops accepting what Codex calls dangerous, and you are asked.
- **agy:** its own modes (it has no Auto), but it edits files in the project without asking. A hook in the profile
  that eixo keeps for it closes that. "For this session" is sent as "once", as to Codex.
- **Cursor:** its SDK cannot ask, only refuse. A `preToolUse` hook asks us before each action. It
  exists only inside our SDK worker, where `~/.cursor/hooks.json` reads as if we were in it. The file
  is not changed, and Cursor outside eixo knows nothing of it.
- **Pi:** uses its own supervised and bypass modes. Because Pi's upstream adapter rejects `interactionMode: "plan"`,
  Plan mode runs Pi in `approval-required` while eixo refuses file edits and prompts on commands.
- **OpenCode:** its own native modes and permission prompts.

A hook that cannot reach the daemon refuses the action.

**`show_media`** never asks, so an HTML page that it renders has no network, except in Bypass. Otherwise a
page could send out what the agent read, or talk to servers on this computer.

**Configuration of the project**, as hooks in `.claude/settings.json` and servers in `.mcp.json`, runs in
every mode on Claude, and in Bypass on Codex and Cursor. The harness's own program asks before it uses them;
its SDK does not. So eixo asks before it starts in such a folder (`src/trust.rs`), but not with `-p`, as
`claude -p` does not either. A git worktree is as trusted as its repository.

**Safety checks in bypass** come with "Asked despite bypass" and the reason. `bypass_safety_prompts`
set to `deny` refuses them unseen. agy and Cursor have no such checks.

**`-p`** starts in the default mode too. It runs until something has to be asked, then stops and names
the flag to use: `--plan`, `--ask`, `--edits`, `--auto` or `--bypass`. With an explicit mode flag, `-p`
(including `--team`) refuses to attach to an open session whose effective mode conflicts instead of
changing another terminal's permissions, refuses any mode mismatch before sending the prompt, and
refuses an older daemon that cannot enforce `expectedMode` at turn dispatch.

**Executors** never get more than their orchestrator. What they ask comes to you with their name.

## Cards

`src/ui/request_card.rs` draws, `src/tui/requests.rs` answers.

- Options, tabs and keys take clicks, and the wheel scrolls. A click counts only
  `request_card_click_guard_ms` after the card came up.
- Questions take an answer of your own ("Other…") unless the harness says no. Several questions are
  tabs (←/→), and are sent after a look over all answers.
- Cursor and Pi have no built-in tool to ask you something, so we give them `ask_user`.
- Control and bidi characters are written out (`\r`, `\u{202e}`), as they could hide a command.

## Secrets

`run_with_secret` is a tool of our own MCP server. The agent passes `argv` (no shell), a reason, and
how the command gets the secret: `sudo`, `stdin` (as one line), `env` or `file`. You see the exact
command, the program it resolves to, the folder, the script if it runs one, and who asks. The agent
gets the output with the secret blanked out, also in base64, hex and URL form.

- `sudo` runs as `sudo -A -k -- …`: one password, one command, and no remembered login.
- A script is read once for the card and compared by hash before it runs.
- In Plan the tool is refused, and `-p` does not offer it.

Commands that ask without the tool get the same card. Agents have stand-ins for `sudo` and `pkexec` in
front of their `PATH`, and `SUDO_ASKPASS`, `SSH_ASKPASS` and `GIT_ASKPASS` point to us.
- **`pkexec`** is the real one, with us as the polkit agent of that one process. Declining ends it. The
  desktop's dialog comes only if we could not register.
- **Plain `sudo`** can remember a login, as always. `/usr/bin/sudo` and `/usr/bin/pkexec` by full path
  go past us.
- **Cursor** shares one worker between sessions, so we find the session by the command it runs.

**Declining a `sudo` or `pkexec` prompt counts as a failed login** for PAM (`faillock`), as closing
their own prompt does. `run_with_secret` asks before `sudo` starts, so declining there does not.

### Your own dialog

`secret_hook` is a shell command that asks in place of the card. It gets the request as JSON on stdin
(what the card shows, never a secret).

| It ends with | Then |
| --- | --- |
| 0 and the secret on stdout | the secret is used (one newline at the end is dropped) |
| 1 | declined, and nobody else asks |
| anything else, no output, or `secret_hook_timeout_secs` | the card asks |

```sh
/settings secret_hook zenity --password --title="$(jq -r .prompt)"
```

### What this does and does not protect

- The secret is not in the conversation, logs, history, notifications or the state kept over a
  reload. A pending card holds off reloads.
- We wipe the buffers we own. Copies in the socket, in JSON parsers and in V8 strings cannot be wiped.
- The program that gets the secret can do what it wants with it, and the card says so.
- Agents run as you. This stops leaks, accidents and prompt injection, not a hostile program that
  already runs as your user.

## What other tools hear

Each request sets OSC 7501 to `blocked` with `permission`, `question` or `auth`, and notifies once,
also when another one is waiting. An answer moves the state on to the next request, or back to
`working` or `idle`. For secrets the text is always a general one.

## Left out

Saved "always allow this command" rules, and our own list of dangerous commands for agy and Cursor in
Bypass.
