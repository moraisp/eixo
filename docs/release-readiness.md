# eixo release readiness

**27 December 2026 · Review of `a8dd2c4` · Beta recommended**

> **Status update (2026-12-27):** All four release blockers documented below from the pre-fix review of `a8dd2c4` have
> now been fixed and covered by automated regressions in [permission_tests.rs](../src/tui/permission_tests.rs),
> [permissions.test.ts](../bridge/test/permissions.test.ts), [history.rs](../src/state/history.rs),
> [flow_tests.rs](../src/tui/flow_tests.rs), and [team_tests.rs](../src/tui/team_tests.rs). Session ownership and
> recovery behavior is documented in [architecture.md](architecture.md#session-ownership-and-recovery). The sections
> below preserve the original pre-fix review findings and measurements.

Keep the Rust TUI and shared Node daemon. The measured frame costs are low, the harness adapters are isolated from
the UI, and the test suite already has the machinery to reproduce subtle failures. **Hold a stable release** until
eixo can guarantee the mode of a submitted prompt and protect a session from stale or incomplete saves. I found
no architectural flaw that calls for a rewrite.

The highest priority is to make two decisions explicit. The daemon must decide whether a turn can start under
the requested permissions. Exactly one writer must own each local transcript at a time.

## Release blockers

All four observations below came from additional tests in a temporary copy. The tests used synthetic data and
scripted sockets. They establish what eixo sent and saved. They do not establish that a real provider executed
a command or that a provider's own transcript was lost. The steps below are regression test specifications.

### 1. A rejected mode change releases the waiting prompt

**Observed.** In a scripted Rust pane, I selected Plan from Bypass and immediately submitted a prompt. The daemon
returned an RPC error for `mode.set`. The pane reverted to Bypass and sent `turn.start` anyway. This breaks the
[documented promise](permissions.md) that a prompt waits for the mode change.

[send_mode_set](../src/tui/permissions.rs#L123) drops the completion sender on both success and failure.
[start_turn](../src/tui/turns.rs#L796) waits for that drop and discards the result. The separate UI message
can report a failure, but it cannot stop the send.

**Fix and verify.** Pass an explicit result to the waiting turn. Require confirmation of the requested mode.
On rejection, disconnect, timeout or a superseding choice, keep the draft and attachments recoverable, clear
the running state and show the effective mode. Never retry a rejected prompt automatically. In
[permission_tests.rs](../src/tui/permission_tests.rs#L126), repeat the successful Plan test with an RPC error,
an `ok: false` result and reversed replies to two mode changes. Assert zero starts on failure and exactly one
start for a confirmed choice. Cover the team worker path as well.

### 2. Headless resume can silently ignore an explicit permission flag

**Observed.** I ran a temporary release binary with `--resume audit --plan -p hello` against an isolated
socket and a matching session index. The daemon returned an attached session with `interactionMode=default`
and `runtimeMode=full-access`. The entire exchange was `session.attach → turn.start → session.close`.
The prompt contained no mode constraint and the CLI exited successfully after a simulated completion.

[run_headless_print](../src/main.rs#L494) puts the flag in creation parameters.
[attach_or_create_session](../src/tui/session.rs#L510) returns the existing session when attachment succeeds.
[The daemon](../bridge/src/bridge.ts#L5334) receives no expected mode on turn start.

**Fix and verify.** Reject a conflicting explicit mode on attach with an actionable error. Avoid silently
changing another terminal's permissions. For both this and the interactive case, let the client send its
expected effective mode or a session revision with the turn. Check it in the daemon at dispatch, including
global bypass and intervening changes. On older daemons, refuse a request whose constraint cannot be enforced.
Exercise fresh, attached and reconnected sessions with Plan and Ask, a matching mode, and a change between
attach and send. A conflict must exit nonzero before any provider call.

### 3. A second writable pane can erase a newer local turn

**Observed.** I gave two scripted main panes the same session ID and one completed turn. Pane A submitted a
second prompt. I delivered the same start and completion events to each pane, then synchronously saved A and B
in that order. The file went from two turns back to one. This exercises the real pane handlers and save path
with controlled event delivery. The experiment did not run two independent terminal processes.

[The daemon](../bridge/src/daemon.ts#L471) allows multiple ordinary attachments and broadcasts to both.
[The event handler](../src/tui/events.rs#L750) builds the incoming ordinary turn only for viewers. A main pane
assumes it already created the turn. [Shutdown](../src/tui/mod.rs#L974) saves its local copy. The
[index lock](../src/state/history.rs#L154) protects the list, while [the transcript](../src/state/history.rs#L427)
is replaced wholesale. Atomic replacement still allows a stale snapshot to win.

**Fix and verify.** Start with one writable owner per session and offer the existing viewer or a fork to
additional terminals. Guard writes across processes with an ownership check or a revision compared under lock.
A lock around the final rename alone still permits stale saves. Transfer ownership only after reloading the
latest state. Test both exit orders, an owner crash, reconnect, reload and intentional rewind. Check turn IDs,
prompts, answers and the index after reopening. A deliberate rewind must still be able to shorten history.

### 4. A save can succeed with missing earlier turns

**Observed at the storage layer.** I saved one turn, then requested a save that expected three hidden turns
and supplied turn four. The call succeeded with turns one and four. This simulates a short file. I did not
induce a real disk failure.

[Eviction](../src/tui/session.rs#L305) queues a save and immediately drains the older turns. The
[writer](../src/state/history.rs#L500) orders dependent jobs and records errors, but the
[next save](../src/state/history.rs#L437) copies whatever prefix exists. A missing file counts as empty.
[Exit and reload](../src/tui/mod.rs#L935) can continue after the synchronous save reports an error through
a toast that the user may never see.

**Fix and verify.** Retain evicted data until its write succeeds. Reject a short prefix before replacing the
file, propagate failures through flush and shutdown, and keep a recoverable copy or offer retry. Test missing
and truncated files, a failed fork copy, disk full, and failure between transcript and index updates. Reopen
after each failure and verify the last complete history or an explicit recovery path.

## Performance

**Normal interaction looks fast on this machine.** Keep the event-driven loop, cached rendering, shared
daemon, streamed deltas and on-demand tool output. Prioritize long-session resume and memory under load.
These are local measurements on Linux, Ryzen 7 9800X3D, Rust 1.99.1 and Node 26.13.0. They exclude model
latency. The standard suites ran once, with their own internal repetitions.

| Standard benchmark | Result | Interpretation |
| --- | ---: | --- |
| 20 turns, repeated / streaming timeline render | 0.34 / 0.46 ms per frame | Plenty of CPU headroom in this part of drawing |
| 200 turns, first / repeated render | 91 / 2.15 ms | A cold render can be noticeable at the large window size |
| 600 lines of streaming code, 60 columns | 2.49 ms, p95 2.56 ms | Good steady performance even with wrapping |
| 60 turns, save / load last 20 | 3.32 / 1.26 ms | Small histories are inexpensive |
| Daemon first start / median of next five | 805 / 340 ms | Reusing the daemon pays off |
| Daemon RSS near startup | 205 MB | A meaningful fixed cost, shared by terminals |
| 400 tool updates / 200 streaming batches | 1.86 / 3.08 ms | Synthetic processing and serialization only |

### A 20-turn window still does work proportional to the entire file

I measured release builds with 16 KiB of plain prompt text per turn, no tools, a warm local filesystem and
five repetitions per size. Each cell is a median. The last column times the two local calls made during
`/resume` together, excluding UI drawing, RPCs and provider startup.

| Turns | JSONL size | Read last 20 | Save last 20 preserving prefix | Read last 20 and build handoff |
| ---: | ---: | ---: | ---: | ---: |
| 100 | 1.65 MB | 0.60 ms | 0.71 ms | 1.56 ms |
| 1,000 | 16.51 MB | 4.02 ms | 6.42 ms | 11.77 ms |
| 5,000 | 82.57 MB | 33.20 ms | 61.76 ms | 100.11 ms |

[The range loader](../src/state/history.rs#L647) reads the whole file and collects all line slices.
[Its test](../src/state/history.rs#L893) checks the returned range, despite a name implying bounded I/O.
[Resume](../src/tui/session.rs#L940) then synchronously [reads every turn again](../src/tui/transcript.rs#L229)
and formats the handoff before attaching, even if the existing session can continue. Routine saves use
a background thread, so save time is primarily disk work. Flush, shutdown and reload can still wait for it.

1. Move resume I/O off the UI loop and defer handoff until the daemon actually needs it. Preserve native
   resume and the existing fallback when the harness has lost the conversation.
2. Add the size sweep to [the Rust benchmark](../src/perf_bench.rs). Measure bytes read, bytes rewritten,
   peak memory and time to first usable frame. A fixed window should read roughly the visible tail on a normal
   resume. Try a reverse scan or sparse offsets before changing storage formats.
3. Run a slow-terminal soak with several sessions and a team. [The daemon](../bridge/src/daemon.ts#L212)
   limits stalled sockets, but [Rust](../src/bridge/client.rs#L364) drains events into an unbounded queue.
   Measure queue depth, RSS, input delay and final transcript completeness. This is an unmeasured risk.
   If the backlog grows, coalesce replaceable updates while preserving approvals, errors and completions.

## Architecture and testing

**The foundation is good.** Rust separates rendering, state and event handling. The Lua host returns effects
and the team logic can run without a terminal. The pinned upstream checkout and adapter tests limit the cost
of provider changes. Keep these boundaries and the native-first policy in [the architecture](architecture.md).

The main maintenance risk is ownership across the socket. [bridge.ts](../bridge/src/bridge.ts) spans about
8,000 lines and coordinates creation, turn start, recovery, mode changes, rewind, fork and harness switching.
The same transitions affect Rust persistence and UI state. A successful RPC, a confirmed state change and
a durable save need distinct outcomes.

- **First**, add a small set of shared wire fixtures for attach, mode changes, starts, completions and errors.
  Exercise Rust decoding and daemon responses against the same examples. Extend the existing capability flags
  for changes that affect permission guarantees. Test an older daemon with a newer client.
- **Then**, extract session transitions into focused modules directly under `bridge/src/` as fixes touch them.
  Keep one owner for the live session and one place that decides whether a turn can start. Preserve the flat
  hot-reload layout. Avoid a broad refactor while the failing cases lack permanent coverage.
- **Bound stalled calls.** [The common RPC path](../src/bridge/client.rs#L583) awaits a reply or disconnect.
  Give short control operations deadlines and remove cancelled requests from the pending map. Test a socket
  that stays open without replying. For a timed-out turn start, reconcile with the daemon before retrying
  to avoid duplicate work. Keep long-running provider operations separately cancellable.

### What passed

| Check | Local result |
| --- | --- |
| `cargo fmt --check` and `cargo clippy --locked --all-targets -- -D warnings` | Clean |
| `cargo test --locked` | 470 passed, one ignored performance suite run separately |
| `npm run typecheck` and `node --test test/*.test.ts` in `bridge/` | Clean, 349 passed |
| Release build in the isolated copy and both [benchmark commands](performance.md#measure) | Completed |

The strongest evidence comes from [real Rust panes over sockets](../src/tui/flow_tests.rs),
[scripted provider tests](../bridge/test/bridge.test.ts), [daemon lifecycle tests](../bridge/test/daemon.test.ts)
and [small-terminal rendering tests](../src/ui/any_size_tests.rs). The 819 passing tests cover many individual
operations. The failures above combine operations that already pass in isolation.

**Before the next release candidate**

1. Commit the four regression cases above. Add one model-free integration lane that runs the compiled Rust
   client against the real daemon with a scripted driver. Include two clients, reconnect, stale replies and
   shutdown during a pending save. Assert disk contents and provider call counts as well as UI state.
2. Put the local checks and a locked release build in CI. I found no checked-in GitHub Actions workflow.
   Start from a fresh checkout with `scripts/upstream.sh setup --dev`, exercise Linux and macOS, and verify
   the documented Rust 1.91 minimum separately from the pinned development toolchain. Smoke-test a clean
   install and an upgrade with old session files in isolated directories.
3. Make benchmarks validate their workload. The Antigravity log lookup in
   [bench-bridge.mjs](../scripts/bench-bridge.mjs#L118) reported zero hits. Separate successful searches
   from misses and assert the expected counts. Keep timing thresholds on a consistent machine.
4. Use [the live check inventory](../scripts/e2e/features.mjs) to select permission, resume, fork and
   team checks for affected harnesses before promotion. Record the tested versions and dates. Keep paid
   checks out of routine CI and label unverified adapters experimental.

## Product work after the blockers

| Order | User need | Smallest useful release |
| --- | --- | --- |
| 1 | Recover a long conversation | When native recovery is exhausted, offer a new session with a preview of what carries over. Preserve the original and avoid replaying tool actions. |
| 2 | Understand and manage stored history | Show disk usage, let users recover unlisted sessions, and preview explicit deletion. Today [the setting](../src/ui/overlays/settings.rs#L173) trims the list while files remain. Keep provider history clearly separate. |
| 3 | Install, diagnose and roll back | Combine existing setup checks, `--daemon-info` and `customize check` into a redacted diagnostic report. Provide a tested path back to a known release with compatible bridge and upstream versions. |
| 4 | Use the UI across terminals | Add rebindable media navigation and playback keys, light-background detection and a readable glyph fallback. Check narrow layouts with graphics on and off. |

Defer extra model knobs and wider adapter support until these workflows are reliable. The [backlog](backlog.md)
already identifies overflow recovery, terminal contrast and viewer keys. The release milestone should be
a user resuming work confidently after a failed request, another terminal opening, or an interrupted save.

## Scope

This was a targeted code and behavior review of the working tree including a pre-existing change in
`src/ui/kitty_media.rs`. The installed upstream commit matched `vendor/UPSTREAM`. The additional probes ran
in a disposable copy and are described here for conversion into permanent tests. No production code changed.
I listed the live checks without calling models. I did not verify macOS, a fresh install, real-provider
behavior, sustained load or code coverage percentages. This review does not certify security.
