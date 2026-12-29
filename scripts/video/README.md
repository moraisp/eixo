# The demonstration video

`npm run video` makes `out/eixo.mp4`: about two and a half minutes, 1920×1080, with a narrator. It calls no model and
needs no sign-in.

What the video shows is eixo itself. The release binary runs in terminals that nobody sees, against its own daemon.
Only the harnesses are replaced: six stand-ins that answer from a script. So menus, the todo list, approvals, the
password card, the team, rollback, themes, plugins and the narrow layout are what eixo draws and does.

## Make it

It needs Node.js 26, Python 3, Chromium, `ffmpeg`, `rsvg-convert`, the font JetBrainsMono Nerd Font, the provider
layer (`scripts/upstream.sh setup`) and the release binary. The voice needs `uv`, which gets Kokoro, a speech model
that runs on this machine, and its files once (350 MB, in `~/.cache/eixo-video`). Without `uv` the video is the same,
but silent.

```sh
cargo build --release
cd scripts/video
npm install
npm run video        # speak, record, then render: about ten minutes
```

| Command | What it does |
| --- | --- |
| `npm run record` | Speaks the lines that are new, plays the scenes and writes `out/cast.json`. Takes as long as the video |
| `npm run render` | Draws the recording frame by frame into `out/eixo.mp4`, with the voice under it |
| `npm run preview` | Plays the recording in a browser, with the voice and a bar to move through it |
| `node record/record.mjs --fast --show --until team` | Tries the scenes up to one, without waiting for the voice, and prints the screens |
| `node compose/render.mjs --stills 12,40.5` | Writes single frames as PNG files, to look at a moment |

## Change it

| To change | Edit | Then |
| --- | --- | --- |
| A caption, the end card | `story/storyboard.mjs` | render |
| What is said, typed and clicked, the camera, the order | `story/storyboard.mjs` | record, render |
| The voice, or how it says a word | `VOICE` in `story/storyboard.mjs` | record, render |
| What the agents say, run and write, and the names of their models | `story/harnesses.ts` | record, render |
| The project they work on, the chart, the plugin, the stand-in programs | `story/project.mjs` | record, render |
| Colors, fonts and the frame around the terminals | `compose/style.css`, `compose/player.js` | render |

A scene has `lines`, each a caption and what the voice says, and a function that does what a person would:
`stage.click(term, "text")`, `term.type(…)`, `stage.keys(…)`. It waits for eixo with `term.waitFor("text")`, so it never
runs ahead of the screen.

**The voice sets the pace.** `stage.line(n)` starts a line only when the one before it has been said, and a scene ends
when its last line has. So the video is as long as its words and what happens between them; there is no length to set.
`stage.at(seconds)` waits for a moment within the line that is spoken, for what should happen at a word.

A harness and a scene meet at gates: `turn.gate("tests")` in `harnesses.ts` waits for `stage.signal("tests")` in the
storyboard.

## How it works

- `record/sandbox.mjs` gives the recording a home, a project and a daemon of its own in `/tmp/eixo-video-<uid>`. Your
  settings, sessions and sign-ins are neither read nor changed.
- `daemon/entry.ts` starts eixo's daemon and swaps two things as its files load: the table of harnesses, for those of
  `daemon/drivers.ts`, and the folder where `sudo` is looked for. Nothing in `bridge/` or `vendor/` is changed.
- `record/pty.py` and `record/term.mjs` run a program in a terminal of a fixed size, keep what it prints with its time,
  and send keys and clicks as a terminal would.
- `voice/speak.py` speaks the lines, and `voice/voice.mjs` keeps each one with its length in `out/voice/`, so a line
  is spoken again only when its text or the voice changes.
- `compose/player.js` shows the recording at any moment: xterm.js draws the terminals, and the images that eixo sends
  with Kitty's protocol are put where it placed them. `compose/render.mjs` asks a browser without a window for each
  frame and hands them to `ffmpeg`.

## What is staged

- **The agents.** Their words, commands and outputs are written down in `harnesses.ts`, and the names of their models
  are examples. No command of theirs runs. The files they edit are written for real, so rollback restores real files,
  and the plugin that the agent "writes" is a real one that eixo loads at `/reload`.
- **`sudo` and `pacman`** are stand-ins from `project.mjs`. The password card and the way the password reaches the
  command are eixo's; nothing runs as root and nothing is installed.
- **The multiplexer.** The window with tabs and panes is drawn by the video. What it shows is real: the title, the
  spinner, "needs you" and the notification come from the OSC sequences that eixo printed, and the pane at the side
  runs the command that eixo's `subagent_hook` was given.
- **The phone** is a terminal of 44 columns in a drawn frame.
- **The narrator** is a speech model. `VOICE.say` tells it how "eixo" sounds.

`settings.json` of the recording sets `subagent_hook_auto`, so the hook hears of an executor when it starts. The
recording starts its pane then and shows it at the click. Started at the click, the pane would open with a warning
about the bar: a viewer loads no plugins, but checks the bar for their items.
