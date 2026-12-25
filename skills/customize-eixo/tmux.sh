#!/bin/sh
# Shows what eixo runs in panes of tmux: subagents, executors of a team, commands in the background.
# For `subagent_hook` and `background_task_hook`, called as: tmux.sh {action}
# hooks.md, next to this file, says what the variables hold.

action=$1

# The pane itself runs this: it follows a log, without what could steer the terminal.
if [ "$action" = show ]; then
  esc=$(printf '\033')
  while :; do
    now=$(tail -n 500 "$2" 2>/dev/null | sed "s/$esc\[[0-9;]*m//g" | tr -d '\000-\010\013-\037\177')
    if [ "$now" != "$shown" ]; then
      printf '\033[H\033[2J%s\n' "$now"
      shown=$now
    fi
    sleep 1
  done
fi

# Outside of tmux there is nothing to do. `open` fails, so that eixo shows it itself.
[ -n "$TMUX_PANE" ] || { [ "$action" != open ]; exit; }

# Each pane is marked with what it shows, so nothing else has to remember it.
id="$EIXO_BG_SESSION_ID/${EIXO_SUBAGENT_ID:-$EIXO_BG_TASK_ID}"
pane=$(tmux list-panes -a -F '#{pane_id} #{@eixo}' | awk -v id="$id" '$2 == id { print $1; exit }')

case $action in
  ended)
    [ -z "$pane" ] || tmux kill-pane -t "$pane"
    exit 0
    ;;
  started) [ -z "$pane" ] || exit 0 ;;
  open) [ -z "$pane" ] || exec tmux select-window -t "$pane" \; select-pane -t "$pane" ;;
  *) echo "tmux.sh: unknown action: $action" >&2 && exit 1 ;;
esac

if [ "$EIXO_SUBAGENT_VIEWER" = 1 ]; then
  # Shows the executor. Closing the pane does not end it.
  show=$EIXO_SUBAGENT_COMMAND
elif [ "$EIXO_SUBAGENT_EXTERNAL" = 1 ]; then
  # The agent itself runs in the pane, and eixo cannot see it end.
  show="$EIXO_SUBAGENT_COMMAND; eixo subagent end --session '$EIXO_BG_SESSION_ID' --id '$EIXO_SUBAGENT_ID'"
elif [ -n "$EIXO_BG_LOG_FILE" ]; then
  show='exec "$EIXO_HOOK" show "$EIXO_LOG"'
else
  [ "$action" != open ]
  exit
fi

# The first one goes to the right of eixo, and the others below it. eixo keeps the keyboard, but for a click.
below=$(tmux list-panes -t "$TMUX_PANE" -F '#{pane_id} #{@eixo}' | awk 'NF > 1 { last = $1 } END { print last }')
if [ -n "$below" ]; then set -- -v -t "$below"; else set -- -h -t "$TMUX_PANE"; fi
[ "$action" = open ] || set -- "$@" -d
[ ! -d "$EIXO_BG_CWD" ] || set -- "$@" -c "$EIXO_BG_CWD"
pane=$(tmux split-window "$@" -e "EIXO_HOOK=$0" -e "EIXO_LOG=$EIXO_BG_LOG_FILE" -P -F '#{pane_id}' "$show") || exit 1
tmux set-option -p -t "$pane" @eixo "$id"
