# Performance

How to measure, where we are, and what was learned. Add a line to the history when a change moves a number, and a section
with numbers when it needs an explanation.

## Measure

```bash
node scripts/bench-bridge.mjs                                                              # daemon, and its start
node scripts/bench-rollback.mjs                                                            # rollback capture, gaps, memory
cargo test --release -- --ignored --nocapture --test-threads=1 perf_bench_rust_suite       # TUI
node scripts/e2e.mjs --harness antigravity,claude,codex --only context_hygiene             # live, calls models
```

Run both suites before and after a change, on the same quiet machine, several times. The live check looks at what the
harnesses really got: no text twice, no tools that do not work here, nothing in `-p` that belongs to a terminal.

## Now

2026-12-25, AMD Ryzen 7 9800X3D, Linux, Rust 1.99.1, Node.js 26.13, release binary 12 MB.

| TUI | |
| --- | ---: |
| Idle | no frames are drawn |
| Frame of 20 finished turns with two images | 0.33 ms |
| Frame while text streams in | 0.40 ms |
| 250 pieces of reasoning, 49 KB | 0.03 ms |
| Saving 60 turns, with `fsync`, on a thread of its own | 3.35 ms |
| Loading the last 20 of 60 turns | 1.08 ms |
| Starting the built-in plugins | 0.22 ms |
| An event for a plugin | 2.8 µs |
| The bar, in each frame | 3.2 µs |

| Daemon | |
| --- | ---: |
| 400 updates of 200 tools | 1.92 ms, 188 KB sent |
| 200 pieces of text, 20 KB in all | 3.04 ms, 115 KB sent |
| Opening the output of a command with a log of 48 MB | 1.61 ms, 260 KB sent |
| 20 keys typed after `@` | 14.4 ms (781 files) |
| 20 keys typed after `/` | 1.33 ms |
| A prompt of 15 MB (images) | 31 ms |
| Starting the daemon until it takes connections | 340 ms, 205 MB |
| The same without the compile cache, so once per version | 816 ms |
| One idle session more | about 1 MB |
| 8 idle sessions | 0.01% of a core |

## What keeps it fast

- The TUI draws only when something changed, and takes up to 64 waiting events before it draws.
- Finished turns, code and Markdown are cached. The key covers every field of a turn: a list kept by hand missed changes.
- The daemon sends pieces of text, not the whole text again, and a tool without its output. The TUI asks for the output
  when a row is opened, and gets at most the last 256 KB.
- An event is encoded once for all terminals.
- Skill folders, the list of files for `@` and the probes of harnesses are cached for seconds to minutes.
- Tool outputs that can be opened again are limited to 4 million characters per session, not only to 256 tools.
- A frame goes out in one piece, and the terminal shows it at once (synchronized output).
- Media in `/tmp` goes after 24 hours or over 100 MB, attachments after 14 days, and the daemon's log is rotated at 5 MB.

### Long sessions and code that streams

2026-12-24, 200 turns with prose, tools and code, all of them drawn (the default shows 20). Times are per frame.

| | Before | After |
| --- | ---: | ---: |
| A code block of 600 lines that is being written, 160 columns | 22.9 ms | 2.3 ms |
| The same, 60 columns | 23.6 ms | 2.3 ms |
| Memory of 200 drawn turns | 75 MB | 41 MB |
| Text that is being written after 200 turns | 2.17 ms | 2.1 ms |
| A live turn with 300 tools, some with 256 KB of output | 2.03 ms | 1.9 ms |

- An open code block keeps the state of the highlighter at its last finished line, so a new token costs only the last
  line.
- A drawn turn is kept once: not its Markdown again, no plain text, and nothing for an older width or theme.
- Left as it is: about 2 ms of the frame with 200 turns is the check whether a turn changed (0.2 ms with 20). Loading
  the syntax definitions takes 0.4 ms, once, at the first code block.

### From the command to the first word

2026-12-24, medians on a real terminal with the cheap models. The first frame is there after 5 to 6 ms in all cases;
"ready" is when a prompt goes straight to the harness.

| Ready after | Before | After |
| --- | ---: | ---: |
| Claude, no daemon yet | 1.09 s | 0.9 s |
| Codex, no daemon yet | 3.3 to 4.6 s | 1.9 to 2.2 s |
| Antigravity, no daemon yet | 0.68 s | 0.47 s |
| Claude, daemon runs | 110 to 145 ms | 92 ms |
| Codex, daemon runs | 1.4 to 1.6 s | 18 ms |
| Antigravity, daemon runs | 16 ms | 12 ms |

| First text of the first prompt | Harness starts with the prompt | Harness started while typing |
| --- | ---: | ---: |
| Codex | 2.3 to 2.5 s | 1.1 to 1.4 s |
| Antigravity | 2.4 to 3.1 s | 1.2 to 1.5 s |
| Claude | 1.0 to 1.2 s | 0.9 to 1.3 s |

- **Daemon:** the socket opens after 340 instead of 460 ms, with 205 instead of 272 MB. Resolving 1,500 modules took
  longer than running them, so imports inside `vendor/` and `node_modules/` are resolved by us. The HTTP client is the
  one of Node.js (110 modules fewer). Node.js lets the heap for new objects grow to 50 MB more than it needs, and is no
  faster for it.
- **A session opens with what is known** about the harness, up to 10 minutes old, and looks again in the background.
  Asking Codex for models and limits takes 1.3 s and happened twice at the first start.
- **The harness starts at the first key of a prompt** (`session.warm`), not when the prompt is sent. Claude's process
  belongs to its first turn, so it gains nothing.
- **Left as it is:**
  - Loading only the driver in use saves 30 to 40 ms and 20 MB, but needs our own list of upstream's ten drivers.
  - Replacing Markdown libraries that the daemon never calls saves 10 to 25 ms, and breaks when upstream uses them.
  - Opening the socket before the imports helps nobody: the first frame does not wait for it, and the first request
    needs the imports.
  - `--optimize-for-size` (110 ms slower), `--single-threaded-gc` (slower) and a smaller heap for new objects (slower).
  - Not measured: a bundle in one file. It needs a build step, and hot reload works on the sources.

### While it runs

2026-12-24, the real daemon and TUI with a scripted harness.

| Daemon | Before | After |
| --- | ---: | ---: |
| From an event of the harness to the bytes for the terminal | 41 ms | 17 ms |
| Heap per session after 250 tools with 100 KB each | 25 MB | 4 MB |
| The same with 320 KB each | 79 MB | 4 MB |
| Sessions with such outputs until the daemon dies | 6 and 3 | does not |
| Closing a Codex session in the middle of a turn | 10 s | 0.04 s |
| A token that streams in | 34 µs of CPU | |

| TUI, 120×40 | CPU of a core | To the terminal | Wakeups per second |
| --- | ---: | ---: | ---: |
| Idle | 0% | 0 | 0 |
| A turn runs, nothing comes | 0.4% | 1.1 KB/s | 63 |
| Text at 50 tokens a second | 1.6% | 20 KB/s | 165 |
| Text at 500 tokens a second | 7% | 136 KB/s | 187 |

- The TUI has 13 MB in memory after a start and a few long answers (3 MB of it its own). 200 drawn turns add
  about 48 MB.
- An image is sent once. When it moves, only its new place is sent.
- Upstream gathers the text of Claude and Codex for 50 ms before we see it. We waited another 40 ms, and now one frame
  of a screen (16 ms). That costs CPU only at speeds no model reaches (500 tokens a second: 4 → 7%).
- A closed session frees its heap (113 → 81 MB after eight of them). The process keeps the pages for the next one.
- **Left as it is:** no limit on frames per second. 400 tool events within 65 ms draw 64 frames, which no harness
  sends for long. Text that scrolls repaints the lines that moved, which is what fills the 136 KB/s.

### File rollback capture and metadata retention

2026-12-29, `node scripts/bench-rollback.mjs` on Linux (Node.js 26.13) with isolated temporary Git and non-Git fixtures.
Before the change, `captureBeforeTurn` ran synchronous `lstatSync` / `readFileSync` loops across all dirty/untracked
files and capped only blob bytes (150 MiB) and turn count (64), allowing 5,000 tiny identical files × 64 turns to retain
320,000 metadata entries. Now capture runs in bounded async batches of 32 files (using `O_NOFOLLOW` + `fstat` identity
checks, bounded reads, per-batch parent-directory revalidation across `setImmediate` yields), enforces a 20,000-entry
per-turn hard cap (failing closed as `unavailable` rather than dropping entries, and capping mid-turn hook/observed
metadata), and evicts oldest turns beyond 50,000 retained session entries.

| `scripts/bench-rollback.mjs` | Before | After |
| --- | ---: | ---: |
| Warm empty Git capture (median of 15) | 3.49 ms | 3.56 ms |
| Git 5,000 untracked 5 B files: wall time (median of 9, 5,000 entries verified) | 27.46 ms | 88.05 ms |
| Git 5,000 untracked 5 B files: longest 1 ms timer gap (median / max) | 24.08 / 24.75 ms | 3.88 / 4.91 ms |
| Git 5,000 files × 64 turns: retained entries (kept / evicted) | 320,000 (64 / 0) | 50,000 (10 / 54) |
| Git 5,000 files × 64 turns: retained heap after forced GC (5 B unique blobs) | 22.81 MiB | 4.40 MiB |
| Non-Git 1,000 5 B files: wall time (median of 7, 1,000 entries verified) | 6.30 ms | 18.75 ms |
| Non-Git 1,000 5 B files: longest 1 ms timer gap (median / max) | 5.59 / 6.18 ms | 1.53 / 2.21 ms |

- Cooperative batching with `O_NOFOLLOW | O_NONBLOCK` + `fstat` single-buffer bounded reads trades extra capture wall time
  on large dirty trees for ~6× shorter event-loop stalls on the shared daemon (83 timer ticks serviced during a 5,000-file
  capture vs 3 before).
- Pre-edit hooks (`stagePreEditPaths` / `recordPreEditPaths`) remain synchronous for single-file safety.

### Media in Antigravity

2026-12-31, 39,000 requests of `agy` 1.6.4 on one machine. It sends all media of a conversation again with each request,
and Google takes about 0.3 MB a second (the connection waits for the receiver 97% of the time). The first token comes
after 5.5 s plus 3.7 s for each megabyte (r² 0.89), no matter how many tokens there are. `agentMedia.ts` gives it copies.
The same `read_file` calls again, from five slow sessions:

| Session | Original | Copies |
| --- | ---: | ---: |
| Music, 21 tracks and some images | 68.0 MB | 5.6 MB |
| Character art | 32.8 MB | 5.3 MB |
| Three more with generated images | 54.5 MB | 7.1 MB |

- **Images:** WebP at 95%, or without loss if that is no larger or below 150 KB. At most 3.75 million pixels and 2,576 on
  the long edge, the largest limit that a provider documents (Claude). Gemini does not document pixels, only 1,120 tokens.
- **Audio:** Opus at 16 kbit/s in one channel, which is what Gemini turns audio into.
- **Video:** H.264 at 640×360 and 10 frames a second, or 1280×720 and 20 for `high`, and more frames if agy asks for them.
  One a second is too few, although that is agy's default: without a rate from agy, Gemini Helium picks the moments
  itself, and saw a word that was there for 0.4 s. ffmpeg's `fps` filter takes frames half a step late unless it rounds up.
- Making a copy took at most 1.9 s, once for each file and section.
- A 95% copy was chosen over 82%, which is half the size: 36 to 50 dB against 34 to 46 dB on 24 real images.
- **Only Antigravity gets copies.** With more than 8 MB of images in a conversation, half of Codex's answers began within
  3.5 s (3.0 s below 1 MB), and Claude's within 5.8 s (4.2 s). Cursor, Pi and OpenCode were not measured.
- **Left as it is:** taking old media out of a conversation. Only a compaction can, and it does.

## Tokens

2026-12-24, input of the first request in an empty folder, with the same prompt and settings:

| | Harness alone, one prompt | In eixo |
| --- | ---: | ---: |
| Codex | 12.9k | 12.7k |
| Antigravity | 12.9k | 12.9k |
| Claude | 36.8k | 43.4k |

Of the 6.6k more for Claude, eixo's own text is about 0.6k. The rest is Claude's `Artifact` tool with 10k, which
`claude -p` does not load, less what `-p` has in its place. No text of ours comes twice. The tools of claude.ai connectors
arrive with the second prompt (10k), and Codex sends its list of skills again when its plugins were not loaded in time.
Both are up to the harness. Antigravity gets 90 tokens on the interaction mode; they stay, because they end an earlier
Plan mode.

What eixo adds to a context, measured in the first turn:

| | Codex | Claude | Antigravity |
| --- | ---: | ---: | ---: |
| The two built-in rules, once per session | about 360 | 523 | about 350 |
| The description of the skill `customize-eixo` | about 130 | 161 | about 130 |

- They are in the system prompt or developer context, so they are cached and survive a compaction.
- `show_media` has a description of 980 bytes and is offered only if the terminal shows images. `-p` gets none of this.
- Results of MCP tools that go through eixo are cut at 32 KB; the rest goes into a file that the agent can read.
- Team mode adds about 800 tokens to the orchestrator: three tools and the role text.

### Team

One task, once per run on a fresh copy: a Python project with three packages, 21 failing tests, one executor per package.
All on Claude Haiku 5.5 at low effort, with `-p`. All tests passed after every run. Cost is in units of an input token:
`input + 1.25 × 5m writes + 2 × 1h writes + 0.1 × cache reads + 5 × output`.

| How | Runs | Time | Cost |
| --- | ---: | ---: | ---: |
| Team of eixo | 3 | 23.1 s (19.7–27.3) | 161k |
| Claude's own subagents | 3 | 26.7 s (24.8–29.8) | 269k |
| One agent alone | 3 | 39.7 s (38.3–42.5) | 186k |

- The samples are small, and the difference in time to native subagents may be chance. The difference in cost is not: an
  executor writes 5 to 8 thousand tokens to the cache, a native subagent 22 to 29.
- A question that needs no executor costs more with team mode on: 72k instead of 63k.
- These runs were before executors could see each other, which adds about 300 tokens to the first request of each.

Two executors, one of which breaks the tests for a while that the other needs. In how many runs did the second change the
file that the first was working on?

| Both on | Without `peers` | With `peers` |
| --- | --- | --- |
| Codex Luna | 2 of 2 | 0 of 3 |
| Antigravity Helium | 2 of 2 | 0 of 3 |
| Claude Haiku | 0 of 2 | 0 of 3 |

**Cache time of executors:** 5 minutes stays the default. By calculation, an hour pays off only if about four in ten
executors get a fix after more than 5 minutes.

### What the live checks cost

2026-12-24, `scripts/e2e.mjs` on Claude, Codex and Antigravity with their default models. Before, each check had a session
or a turn of its own, and the harnesses ran one after the other. Now checks share turns, and harnesses run side by side.

| | Before | After |
| --- | ---: | ---: |
| Checks per harness | 45 | 58 |
| Turns: Claude, Codex, Antigravity | 55, 58, 54 | 30, 35, 31 |
| More calls for titles of sessions, each | about 37 | 1 |
| Requests to the model, about, without those for titles | 127, 119, 111 | 101, 86, 80 |
| All three | 264 s | 91 s |
| One harness at 30 requests a minute, the limit of Cursor | | 200 s |

Requests are turns plus tool calls, so an estimate.

## History

| Date | Change | Effect |
| --- | --- | --- |
| 2026-12-23 | First audit of the TUI | No frames while idle (was 16 a second). Streaming frame 1.20 → 0.37 ms |
| 2026-12-23 | First audit of the daemon | 400 tool updates 152 → 1.6 ms. 20 KB of streamed text 6 MB → 115 KB on the socket. Opening a large log 118 → 0.6 ms |
| 2026-12-23 | Cache keys cover every field of a turn | Streaming frame 0.38 → 0.50 ms, and no missed changes |
| 2026-12-24 | Harness state is shared with executors | A Codex executor is created in 0.02 s (was 1.4 to 2.2) |
| 2026-12-24 | The bar is drawn from settings | 1.1 → 3.3 µs per frame |
| 2026-12-24 | Rules in place of notes in the first prompt | 80 to 100 tokens more per session, kept through compactions |
| 2026-12-24 | Large requests are read once | A prompt of 15 MB 580 → 31 ms |
| 2026-12-24 | Live checks share sessions and turns | About 40% fewer turns for 13 more checks. Three harnesses 264 → 91 s |
| 2026-12-24 | Wrapped lines continue under their text | None: streaming frame 0.43 → 0.41 ms, live turn 1.89 → 1.95 ms |
| 2026-12-24 | Second audit of the daemon | Start 460 → 340 ms and 272 → 205 MB. Codex is ready in 18 ms (was 1.4 s) when the daemon runs. Long outputs no longer fill the heap |
| 2026-12-24 | Harness starts while the prompt is typed | First text of Codex and Antigravity more than 1 s sooner |
| 2026-12-24 | Text waits one frame, not 40 ms | From harness to terminal 41 → 17 ms |
| 2026-12-25 | Pre-release security, stability, compaction & media hardening | No regressions: idle frame 0.34 → 0.33 ms, streaming 0.43 → 0.40 ms, daemon start 340 ms / 205 MB, 48 MB log tail 2.1 → 1.61 ms |
| 2026-12-25 | Harnesses get the skill `customize-eixo` themselves, in place of a rule that names it | About 70 tokens more per session (Claude: 161 for 92) |
| 2026-12-27 | [Release readiness audit](release-readiness.md#performance) | Streaming frame 0.46 ms, daemon start 340 ms / 205 MB. Reading the last 20 turns and preparing handoff took 1.56 ms at 100 turns and 100.11 ms at 5,000 turns with 16 KiB prompts |
| 2026-12-27 | Release-blocker fixes (mode gating, exclusive session lease, durable eviction and recovery) | Single run after fixes: idle frame 0.33 ms, streaming 0.40 ms, save 60 turns 3.14 ms, load 20 of 60 1.05 ms. Daemon 400 tool updates 1.86 ms, 200 stream deltas 3.02 ms, start 352 ms / 204 MB |
| 2026-12-29 | File rollback metadata cap (50k session / 20k turn entries) and bounded async capture batching | `scripts/bench-rollback.mjs` (5,000 untracked 5 B files): 1 ms timer gap 24.08 → 3.88 ms (non-Git 1k files 5.59 → 1.53 ms); 64-turn retained entries 320k → 50k (10 kept, 54 evicted) and retained heap 22.81 → 4.40 MiB |
