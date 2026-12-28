# Hooks and terminal multiplexers

A hook is a command in `settings.json` that eixo runs in place of something of its own. With them, a multiplexer such as
tmux, Zellij, WezTerm, Kitty or Herdr can show in panes what eixo would show inside.

| Setting | Runs when | In place of |
| --- | --- | --- |
| `subagent_hook` | a subagent, or an executor of a team, is clicked. With `subagent_hook_auto` also when one starts and ends | the view inside eixo |
| `background_task_hook` | the same for commands in the background, with `background_task_hook_auto` | the drawer of `Alt+B` |
| `open_hook` | a link, file or image is opened | eixo's viewer, or the program of the system |
| `secret_hook` | an agent's command needs a password or a token | the card that asks for it |

Hooks run commands of the user, so they count from the next `/reload` when a file was changed. `eixo customize check`
says if a hook cannot start.

## Set up a multiplexer

1. Find out which one eixo runs in: `$TMUX`, `$ZELLIJ`, `$WEZTERM_PANE`, `$KITTY_WINDOW_ID`, `$HC_TERMINAL_ID` (Herdr).
   If the shell of the agent has none of them, ask.
2. **Herdr:** `eixo --setup=herdr` does all of it (hooks, the `eixo_viewer` mod, and an `eixo` entry in Herdr's `programs.json` dropdown). It says which hooks or entries of the user it replaces.
3. **tmux** (3.1 or newer): copy [tmux.sh](tmux.sh) to `~/.config/eixo/hooks/tmux.sh`, keep it executable, and set the
   hooks as below. Panes open to the right of eixo and close by themselves.
4. **Another one:** write the same script with its commands. `tmux.sh` shows what has to be there; what to replace is
   opening a pane, finding it again, going to it and closing it. Look them up with its `--help`, as versions differ:
   - WezTerm: `wezterm cli split-pane --right -- <command>` prints the id of the pane; `activate-pane`, `kill-pane`
   - Kitty: `kitten @ launch --location=vsplit --var eixo=<id> <command>`, then `--match var:eixo=<id>` with `focus-window`
     and `close-window`. It needs `allow_remote_control` in `kitty.conf`
   - Zellij: `zellij run --direction right --close-on-exit -- <command>`
5. Run the script by hand with the variables set, `started` and then `ended`, before you tell the user that it works. Then
   `eixo customize check`, and the user types `/reload`.

```json
{
  "subagent_hook": "~/.config/eixo/hooks/tmux.sh {action}",
  "subagent_hook_auto": true,
  "background_task_hook": "~/.config/eixo/hooks/tmux.sh {action}",
  "background_task_hook_auto": false
}
```

With `background_task_hook_auto` each command in the background gets a pane, which is a lot for some. Without it, they open
with a click. `team_auto_open_panes` limits how many executors open by themselves. To undo all of it, remove the keys.

Good to know in a multiplexer:

- eixo sets the title of the terminal to the one of the session: `#{pane_title}` in tmux. Its state goes out as
  progress (OSC 9;4) and as OSC 7501, and notifications as OSC 9, 99 or 777, by terminal.
- Images need the graphics of Kitty, so in tmux, screen and Zellij eixo shows files as text rows. `EIXO_FORCE_KITTY=1`
  turns images on anyway, `EIXO_NO_KITTY=1` turns them off.
- `eixo --view <session>` shows a session in another terminal, without taking part.
- `eixo subagent spawn --id <id> --title <text> -- <command>` shows an agent of the user's own in the list of subagents, and
  the hook starts it. `eixo subagent --help` has the rest.

## What a hook gets

It runs with `sh -c` in the folder of the session, without input. Values come twice: as `{name}`, already quoted for the
shell, and as a variable. Take the variables in a script.

**`subagent_hook` and `background_task_hook`**

| Placeholder | Variable | What |
| --- | --- | --- |
| `{action}` | `EIXO_BG_ACTION` | `open` (a click), `started`, `ended` |
| `{task_id}` | `EIXO_BG_TASK_ID` | Which one. With `{session_id}` it is unique |
| `{session_id}` | `EIXO_BG_SESSION_ID` | The session of eixo |
| `{log_file}` | `EIXO_BG_LOG_FILE` | What it did so far, as text. Can be empty. For a subagent the file is written anew each time, so do not follow it with `tail -f` |
| `{label}` | `EIXO_BG_LABEL` | A short name |
| `{command}` | `EIXO_BG_COMMAND` | The command; for a subagent see below |
| `{kind}` | `EIXO_BG_KIND` | `subagent`, or what kind of task |
| `{cwd}`, `{driver}` | `EIXO_BG_CWD`, `EIXO_BG_DRIVER` | Folder and harness |
| `{item_id}` | `EIXO_BG_ITEM_ID` | Only tasks: the step in the conversation |
| `{subagent_id}` | `EIXO_SUBAGENT_ID` | Only subagents, as all below |
| `{model}`, `{prompt}` | `EIXO_SUBAGENT_MODEL`, `EIXO_BG_PROMPT` | Its model and its task |

- `EIXO_SUBAGENT_VIEWER=1`: an executor of a team. `EIXO_SUBAGENT_COMMAND` shows it live, and closing the pane does not end it.
- `EIXO_SUBAGENT_EXTERNAL=1`: `EIXO_SUBAGENT_COMMAND` *is* the agent. Run it, and `eixo subagent end` after it.
- Neither: a subagent of the harness. Show the log.
- `EIXO_HOOK_SEQ` grows with each call. Calls come one after the other, each up to 5 seconds.

**`open_hook`**

| Placeholder | Variable | What |
| --- | --- | --- |
| `{kind}` | `EIXO_OPEN_KIND` | `url`, `markdown`, `text`, `image`, `pdf`, `video`, `audio`, `html`, `dir`, `binary` |
| `{target}` | `EIXO_OPEN_TARGET` | The address or path. Also as `{url}` or `{path}`, of which the other is empty |
| `{line}` | `EIXO_OPEN_LINE` | A line in a text, or empty |
| `{mime}`, `{title}` | `EIXO_OPEN_MIME`, `EIXO_OPEN_TITLE` | Can be empty |
| `{before}`, `{after}`, `{compare_mode}` | `EIXO_OPEN_BEFORE`, … | Two images that are compared |
| `{remote}` | `EIXO_OPEN_REMOTE` | Whether eixo runs over SSH: `true` or `false`, in the variable `1` or `0` |
| `{cwd}`, `{session_id}` | `EIXO_OPEN_CWD`, `EIXO_OPEN_SESSION_ID` | As above |

**How it ends counts.** 0, or still running after 5 seconds (`open_hook_timeout_ms` for `open_hook`), means that it is
shown. Anything else means that it is not: eixo then shows it itself, so a hook should fail for what it does not want. The
first line on stderr is shown to the user. A `subagent_hook` may also print `open` or `closed` on stdout so eixo's bar
reflects whether its side pane is currently visible.

## Examples

Text files in VS Code, everything else as before:

```json
{ "open_hook": "case {kind} in text|markdown) code --goto {path}:{line} ;; *) exit 1 ;; esac" }
```

Text files in an editor, over eixo in tmux:

```json
{ "open_hook": "case {kind} in text|markdown) tmux display-popup -E -w 90% -h 90% \"${EDITOR:-vi} {path}\" ;; *) exit 1 ;; esac" }
```

**`secret_hook`** is different: it gets the request as JSON on stdin (`prompt` is the question) and prints the secret. 0 with
output is the answer, 1 means declined, and with anything else the card asks. It may take `secret_hook_timeout_secs`. The
secret goes to the command that needs it, never to the agent, so do not write a hook that logs it.

```json
{ "secret_hook": "zenity --password --title=\"$(jq -r .prompt)\"" }
```
