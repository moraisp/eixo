// Turn lifecycle of the bridge against a fake harness: starting, stopping, losing and rewinding turns.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { DatabaseSync } from "node:sqlite";
import test, { type TestContext } from "node:test";

import * as Effect from "effect/Effect";

import { BridgeFixture, FakeHarness, until } from "./fakeDriver.ts";
import { inspectCursorCompactionRun } from "../src/cursorCompaction.ts";
import { SessionFileRollbackStore } from "../src/fileRollback.ts";
import { ItemDetails, MAX_ITEM_CHARS } from "../src/itemDetails.ts";
import { McpEndpoint } from "../src/mcpEndpoint.ts";
import * as ServerSettings from "../../vendor/t3code/apps/server/src/serverSettings.ts";

async function setup(t: TestContext, configure: (h: FakeHarness) => void = () => {}, session = {}) {
  const harness = new FakeHarness();
  configure(harness);
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true, ...session });
  return { harness, fx, bridge: fx.bridge, sessionId };
}

const settle = () => new Promise((r) => setTimeout(r, 40));
const NEARLY_FULL = { usedTokens: 90_000, maxTokens: 100_000, updatedAt: "2026-01-01T00:00:00.000Z" };

for (const force of [false, true]) {
  test(`stopping while the harness opens never runs the prompt (force: ${force})`, async (t) => {
    const { harness, fx, bridge, sessionId } = await setup(t, (h) => {
      h.openStarted = Promise.withResolvers<void>();
      h.openGate = Promise.withResolvers<void>();
    });
    const start = bridge.startTurn({ sessionId, text: "rm -rf build" });
    await harness.openStarted!.promise;
    const stop = bridge.interruptTurn({ sessionId, force });
    harness.openGate!.resolve();
    harness.openGate = null;
    harness.openStarted = null;
    await stop;
    assert.equal((await start).interrupted, true);
    assert.deepEqual(harness.prompts, []);
    assert.deepEqual(fx.of("turn.completed").map((p) => p.status), ["interrupted"], "reported exactly once");

    await bridge.startTurn({ sessionId, text: "next" });
    assert.deepEqual(harness.prompts, ["next"]);
  });
}

test("long outputs do not fill the memory, and the latest ones can be read", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "build" });
  const { runtime } = harness;
  const threadId = runtime.active!.input.threadId;
  const output = "x".repeat(MAX_ITEM_CHARS / 4);
  for (let i = 0; i < 6; i++) {
    const turnItem = { id: `cmd-${i}`, threadId, type: "command_execution", status: "completed", input: "make", output };
    await runtime.emit({ type: "turn_item.updated", threadId, turnItem });
  }
  await runtime.finish("completed");
  await until("the end of the turn", () => fx.of("turn.completed").length === 1);
  assert.equal((bridge.getItemDetail(sessionId, "cmd-5").item as { output?: string }).output, output);
  bridge.getItemDetail(sessionId, "cmd-3");
  assert.equal(bridge.getItemDetail(sessionId, "cmd-1").item, null);
});

test("a harness is asked what it offers once, and again only behind the user's back", async (t) => {
  const { harness, bridge } = await setup(t, (h) => (h.firstCheckMs = 30));
  assert.equal(harness.snapshots, 0, "loading it has asked already");
  harness.snapshotMs = 100;
  const open = (extra = {}) => bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true, ...extra });
  const startedAt = Date.now();
  await open({ parentSessionId: "lead" });
  assert.equal(harness.snapshots, 0, "an executor takes what is known");
  await open();
  assert.ok(Date.now() - startedAt < 90, "nor does the next session wait");
  await until("the check in the background", () => harness.snapshots === 1);
});

test("a harness that was started for a prompt is the one that gets it", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await Promise.all([bridge.warmSession({ sessionId }), bridge.warmSession({ sessionId })]);
  await bridge.warmSession({ sessionId });
  assert.equal(((await bridge.attachSession(sessionId)).session as any).harnessState, "warm");
  await fx.turn(harness, sessionId, "u1");
  assert.deepEqual([harness.runtimes.length, harness.threads], [1, 1]);
  assert.deepEqual(harness.prompts, ["u1"]);
});

test("a forced stop that comes after the end of the turn does not end another one", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await fx.turn(harness, sessionId, "u1");
  const stop = bridge.interruptTurn({ sessionId, force: true });
  await bridge.startTurn({ sessionId, text: "u2" });
  assert.equal((await stop).interrupted, false);
  assert.deepEqual(fx.of("turn.completed").map((p) => p.status), ["completed"]);
  assert.deepEqual(harness.prompts, ["u1", "u2"]);
});

test("closing a session while its harness opens leaves nothing running", async (t) => {
  const { harness, bridge, sessionId } = await setup(t, (h) => {
    h.openStarted = Promise.withResolvers<void>();
    h.openGate = Promise.withResolvers<void>();
  });
  const start = bridge.startTurn({ sessionId, text: "work" });
  await harness.openStarted!.promise;
  const close = bridge.closeSession(sessionId);
  harness.openGate!.resolve();
  await close;
  await start;
  await until("the harness to close", () => harness.closed === harness.runtimes.length);
  assert.equal(harness.runtimes.length, 1);
  assert.deepEqual(harness.prompts, []);
});

test("callers that need the harness at the same time share one", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, (h) => (h.canCompact = true));
  await fx.turn(harness, sessionId, "u1");
  await bridge.interruptTurn({ sessionId, force: true });
  harness.openStarted = Promise.withResolvers<void>();
  harness.openGate = Promise.withResolvers<void>();
  const compact = bridge.compactSession({ sessionId });
  await harness.openStarted.promise;
  // A second caller that also invokes #ensureReady (rewind/fork/compact) waits on the same open,
  // while startTurn is refused because compaction is already busy.
  const startErr = assert.rejects(bridge.startTurn({ sessionId, text: "u2" }), /already running/);
  harness.openGate.resolve();
  await startErr;
  assert.equal((await compact).ok, true);
  assert.equal(harness.runtimes.length, 2, "one before the stop, one after");
});

test("a second prompt is refused while a turn runs, and the running turn is unharmed", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  await assert.rejects(bridge.startTurn({ sessionId, text: "u2" }), /already running/);
  await until("the provider turn", () => harness.runtime.active !== null);
  await settle();
  await bridge.interruptTurn({ sessionId });
  assert.equal(harness.interrupts, 1, "the running turn can still be stopped");
  await harness.runtime.finish("interrupted");
  await until("turn.completed", () => fx.of("turn.completed").length === 1);
});

test("a prompt right after a stop waits until the harness is done with the stop", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  await until("the provider turn", () => harness.runtime.active !== null);
  await settle();
  const gate = Promise.withResolvers<void>();
  harness.stopping = gate.promise;
  const stop = bridge.interruptTurn({ sessionId });
  await harness.runtime.finish("interrupted");
  await until("turn.completed", () => fx.of("turn.completed").length === 1);
  const next = bridge.startTurn({ sessionId, text: "u2" });
  await settle();
  assert.deepEqual(harness.prompts, ["u1"]);
  gate.resolve();
  await stop;
  await next;
  assert.deepEqual(harness.prompts, ["u1", "u2"]);
});

test("force-stopping background compaction does not hold up the next prompt", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, (h) => (h.canCompact = true));
  await fx.turn(harness, sessionId, "u1");
  await bridge.compactSession({ sessionId, backgroundAuto: true });
  await bridge.interruptTurn({ sessionId, force: true });
  await bridge.startTurn({ sessionId, text: "u2" });
  assert.equal(harness.prompts.at(-1), "u2");
});

test("a prompt sent during background compaction waits for it, and Esc withdraws only the prompt", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, (h) => (h.canCompact = true));
  await fx.turn(harness, sessionId, "u1");
  await bridge.compactSession({ sessionId, backgroundAuto: true });
  const withdrawn = bridge.startTurn({ sessionId, text: "withdrawn" });
  await settle();
  await bridge.interruptTurn({ sessionId });
  const waiting = bridge.startTurn({ sessionId, text: "waiting" });
  await settle();
  assert.deepEqual(harness.prompts, ["u1", "/compact"]);
  await harness.runtime.finish();
  assert.equal((await withdrawn).interrupted, true);
  await waiting;
  assert.deepEqual(harness.prompts, ["u1", "/compact", "waiting"]);
});

test("joining a session tells whether a turn runs and which approvals it waits for", async (t) => {
  const { harness, bridge, sessionId } = await setup(t);
  const join = async () => (await bridge.attachSession(sessionId)).session as any;
  assert.equal((await join()).isRunning, false);
  await bridge.startTurn({ sessionId, text: "u1" });
  await until("the provider turn", () => harness.runtime.active !== null);
  await settle();
  const request = { id: "r1", providerTurnId: harness.runtime.active!.id, kind: "command", status: "pending" };
  await harness.runtime.emit({ type: "runtime_request.updated", runtimeRequest: request });
  await settle();
  const joined = await join();
  assert.equal(joined.isRunning, true);
  assert.deepEqual(joined.pendingRequests, [request]);
  await harness.runtime.emit({ type: "runtime_request.updated", runtimeRequest: { ...request, status: "resolved" } });
  await harness.runtime.finish();
  await settle();
  const after = await join();
  assert.deepEqual([after.isRunning, after.pendingRequests], [false, []]);
});

test("a shared process closes only once every session has left it", async (t) => {
  const harness = new FakeHarness("codex");
  harness.shared = true;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const open = async () => {
    const { sessionId } = await fx.bridge.createSession({ driver: "codex", cwd: "/tmp" });
    await fx.turn(harness, sessionId, "u1");
    return sessionId;
  };
  const [first, second] = [await open(), await open()];
  assert.equal(harness.runtimes.length, 1);
  const closing = [fx.bridge.closeSession(first), fx.bridge.closeSession(second)];
  await until("both leave", () => harness.unloads.length === 2);
  harness.unloads[0]!();
  await settle();
  assert.equal(harness.closed, 0, "the second one still needs an answer");
  harness.unloads[1]!();
  await Promise.all(closing);
  assert.equal(harness.closed, 1);
});

test("closing a session stops its turn in a process that others share", async (t) => {
  const harness = new FakeHarness("codex");
  harness.shared = true;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const open = async () => (await fx.bridge.createSession({ driver: "codex", cwd: "/tmp" })).sessionId;
  const [first, second] = [await open(), await open()];
  await fx.turn(harness, first, "u1");
  await fx.bridge.startTurn({ sessionId: second, text: "a long build" });
  await settle();
  const closing = fx.bridge.closeSession(second);
  await until("it to leave", () => harness.unloads.length === 1);
  assert.equal(harness.interrupts, 1);
  harness.unloads[0]!();
  await closing;
  harness.unloads.push = (done) => (done!(), 0);
});

test("a question the agent does not wait for is answered with a message", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  await until("the provider turn", () => harness.runtime.active !== null);
  await settle();
  const ask = async (id: string) => {
    const request = {
      id,
      providerTurnId: harness.runtime.active!.id,
      kind: "user_input",
      status: "pending",
      responseCapability: { type: "message" },
    };
    const questions = [{ id: "0", question: "Which color?", options: [{ label: "Red" }, { label: "Blue" }] }];
    const { threadId } = harness.runtime.active!.input;
    const turnItem = { id: `item-${id}`, threadId, type: "user_input_request", status: "waiting", requestId: id, questions };
    await harness.runtime.emit({ type: "turn_item.updated", turnItem });
    await harness.runtime.emit({ type: "runtime_request.updated", runtimeRequest: request });
    await settle();
  };
  await ask("r1");
  const answered = await bridge.respondToRequest({ sessionId, requestId: "r1", answers: { "0": "Blue" } });
  assert.deepEqual(answered, { ok: true });
  assert.deepEqual(harness.steers, ["Which color?\nBlue"]);
  assert.equal(fx.of("runtime_request.updated").at(-1).request.status, "resolved");

  await ask("r2");
  await harness.runtime.finish();
  await settle();
  const late = await bridge.respondToRequest({ sessionId, requestId: "r2", answers: { "0": "Red" } });
  assert.deepEqual(late, { ok: true, prompt: "Which color?\nRed" });
  assert.equal(harness.steers.length, 1);
});

test("a crashed harness fails the turn and the next prompt opens a new one", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, {
    recoveryConfig: { autoResumeOnError: false },
  });
  await bridge.startTurn({ sessionId, text: "u1" });
  await harness.runtime.crash("app-server exited");
  await until("turn.completed", () => fx.of("turn.completed").length === 1);
  const [done] = fx.of("turn.completed");
  assert.equal(done.status, "failed");
  assert.match(done.failure.message, /app-server exited/);
  assert.equal(bridge.hasActiveWork, false);
  // The failure is told at once; the next prompt waits for the dead harness to be closed.
  await bridge.startTurn({ sessionId, text: "u2" });
  assert.equal(harness.closed, 1);
  assert.equal(harness.runtimes.length, 2);
});

test("signing out ends the running turn", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  await bridge.authLogout({ driver: "fake" });
  assert.deepEqual(fx.of("turn.completed").map((p) => p.status), ["interrupted"]);
  assert.equal(bridge.hasActiveWork, false);
  assert.equal(harness.closed, 1);
});

test("a conversation that cannot be reopened continues from its transcript, never silently empty", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await fx.turn(harness, sessionId, "the word is OSPREY");
  await bridge.interruptTurn({ sessionId, force: true });
  harness.failResume = true;
  await bridge.startTurn({ sessionId, text: "which word?" });
  assert.match(harness.prompts.at(-1)!, /OSPREY[\s\S]*which word\?/);

  // A session resumed from disk has no transcript here: say so instead of forgetting everything.
  const resumed = await bridge.createSession({ driver: "fake", cwd: "/tmp", nativeThreadId: "gone", headless: true });
  await assert.rejects(bridge.startTurn({ sessionId: resumed.sessionId, text: "hi" }), /Could not reopen/);
  const withContext = await bridge.createSession({
    driver: "fake",
    cwd: "/tmp",
    nativeThreadId: "gone",
    handoffContext: "it was HERON",
    headless: true,
  });
  await bridge.startTurn({ sessionId: withContext.sessionId, text: "hi" });
  assert.match(harness.prompts.at(-1)!, /HERON/);
});

const TURNS = Array.from({ length: 40 }, (_, i) => `## Turn ${i + 1}\n\nUser: ask ${i + 1}\n\nAssistant: ${"y".repeat(300)}\n\n`);

/** Two harnesses, and a session that was just switched to the second with a conversation of 40 turns. */
async function switched(t: TestContext, contextWindow?: number) {
  const to = new FakeHarness("fakeb");
  to.contextWindow = contextWindow;
  const fx = new BridgeFixture(new FakeHarness("fake"), to);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true });
  await fx.bridge.switchHarness({ sessionId, driver: "fakeb", transcriptSummary: TURNS.join("") });
  /** The harness answers the prompt it got last. */
  const answer = async (text: string) => {
    const { input } = to.runtime.active!;
    const item = { id: `a-${to.prompts.length}`, type: "assistant_message", threadId: input.threadId, status: "completed", text };
    await to.runtime.emit({ type: "turn_item.updated", threadId: input.threadId, turnItem: item });
    await to.runtime.finish();
  };
  return { to, fx, bridge: fx.bridge, sessionId, answer };
}

test("switching harness hands over the whole conversation", async (t) => {
  const { to, fx, bridge, sessionId } = await switched(t);
  await fx.turn(to, sessionId, "go on");
  for (let n = 1; n <= 40; n++) assert.ok(to.prompts[0]!.includes(`ask ${n}\n`), `turn ${n}`);
  assert.match(to.prompts[0]!, /go on$/);
  await fx.turn(to, sessionId, "and on");
  assert.equal(to.prompts[1], "and on", "it is said once");

  // The harness loses the conversation later: what was handed over is still known.
  await bridge.interruptTurn({ sessionId, force: true });
  to.failResume = true;
  await bridge.startTurn({ sessionId, text: "still there?" });
  assert.match(to.prompts.at(-1)!, /ask 1\n[\s\S]*ask 40\n[\s\S]*and on[\s\S]*still there\?$/);
});

test("a conversation too long for the new harness is compacted before the prompt", async (t) => {
  const { to, fx, bridge, sessionId, answer } = await switched(t, 8_000);
  const start = bridge.startTurn({ sessionId, text: "go on" });
  for (let parts = 0; ; ) {
    await until("a prompt", () => to.prompts.length > parts);
    if (to.prompts.at(-1)!.endsWith("go on")) break;
    assert.match(to.prompts.at(-1)!, /Reply with the summary only/);
    await answer(`SUMMARY ${++parts}`);
  }
  await start;
  const prompt = to.prompts.at(-1)!;
  assert.match(prompt, /SUMMARY \d[\s\S]*ask 40\n[\s\S]*go on$/);
  assert.ok(!prompt.includes("ask 1\n"), "the oldest turns are in the summary");
  assert.match(fx.of("tool.updated").at(-1).summary.label, /summarized/, "the user is told");
  await to.runtimes[0]!.finish();
  await until("the turn to end", () => fx.events.some((e) => e.event === "turn.completed" && e.sessionId === sessionId));
  assert.equal(to.closed, to.runtimes.length - 1, "only the conversation itself stays open");
});

test("a compaction that fails or is stopped loses nothing", async (t) => {
  const { to, bridge, sessionId } = await switched(t, 8_000);
  const failed = assert.rejects(bridge.startTurn({ sessionId, text: "one" }), /could not be compacted/);
  await until("the summary to start", () => to.prompts.length === 1);
  await to.runtime.finish("failed");
  await failed;

  const stopped = bridge.startTurn({ sessionId, text: "two" });
  await until("the summary to start again", () => to.prompts.length === 2);
  await bridge.interruptTurn({ sessionId });
  assert.equal((await stopped).interrupted, true);
  await until("the summary to be given up", () => to.closed === to.runtimes.length - 1);
  assert.ok(to.prompts.every((p) => p.includes("ask 1\n")), "both tries had the first turn");
});

test("switching harness keeps its context until a prompt really delivers it", async (t) => {
  const from = new FakeHarness("fake");
  const to = new FakeHarness("fakeb");
  const fx = new BridgeFixture(from, to);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true });
  await fx.turn(from, sessionId, "the word is OSPREY");
  await fx.bridge.switchHarness({ sessionId, driver: "fakeb" });

  to.openStarted = Promise.withResolvers<void>();
  to.openGate = Promise.withResolvers<void>();
  const stopped = fx.bridge.startTurn({ sessionId, text: "first" });
  await to.openStarted.promise;
  await fx.bridge.interruptTurn({ sessionId });
  to.openGate.resolve();
  to.openGate = null;
  to.openStarted = null;
  await stopped;
  to.failStart = true;
  await assert.rejects(fx.bridge.startTurn({ sessionId, text: "second" }), /overloaded/);
  to.failStart = false;
  await fx.bridge.startTurn({ sessionId, text: "third" });
  assert.match(to.prompts.at(-1)!, /OSPREY[\s\S]*third/);
  await to.runtime.finish();
  await until("the turn to end", () => !fx.bridge.hasActiveWork);
  await fx.bridge.startTurn({ sessionId, text: "fourth" });
  assert.equal(to.prompts.at(-1), "fourth", "delivered once");
});

const wakeUp = (sessionId: string, extra = {}) => ({
  threadId: `thread:${sessionId}`,
  providerThreadId: "pt-1",
  driver: "fake",
  detail: "bg task done",
  delivery: "message_text",
  ...extra,
});

test("rewind and fork cut at the turn the user sees, whatever ran in between", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await fx.turn(harness, sessionId, "u1", { uiTurn: 1 }); // turn-1
  await harness.offerContinuation(wakeUp(sessionId)); // turn-2, still UI turn 1
  await until("the continuation", () => harness.prompts.length === 2);
  await harness.runtime.finish();
  await until("the continuation to end", () => !bridge.hasActiveWork);
  await fx.turn(harness, sessionId, "u2", { uiTurn: 2 }); // turn-3
  harness.failStart = true;
  await assert.rejects(bridge.startTurn({ sessionId, text: "u3", uiTurn: 3 }));
  harness.failStart = false;

  const fork = (keepTurns: number) => bridge.forkSession({ sessionId, keepTurns, totalVisibleTurns: 3, closeSource: false });
  await fork(3);
  await fork(2);
  await fork(1);
  assert.deepEqual(harness.forks, ["head", "head", "turn-2"], "u3 never ran, so keeping 2 is the head");

  const dropFailed = await bridge.rewindSession({ sessionId, turns: 1, totalVisibleTurns: 3 });
  assert.equal(dropFailed.mode, "native");
  assert.deepEqual(harness.rollbacks, [], "nothing to roll back");
  await bridge.rewindSession({ sessionId, turns: 1, totalVisibleTurns: 2 });
  assert.deepEqual(harness.rollbacks, ["turn-2"], "the continuation belongs to u1");
  await bridge.rewindSession({ sessionId, turns: 1, totalVisibleTurns: 1 });
  assert.deepEqual(harness.rollbacks, ["turn-2", "thread_start"]);
});

test("rewinding past what this daemon saw restarts the harness from the kept transcript", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, { nativeThreadId: "from-disk" });
  await fx.turn(harness, sessionId, "u6", { uiTurn: 6 });
  const res = await bridge.rewindSession({
    sessionId,
    turns: 3,
    totalVisibleTurns: 6,
    keptTranscriptSummary: "we talked about HERON",
  });
  assert.equal(res.mode, "reseeded");
  assert.equal(res.remainingTurns, 3);
  assert.equal(harness.closed, 1, "the old harness still knows the whole conversation");
  await bridge.startTurn({ sessionId, text: "go on", uiTurn: 4 });
  assert.match(harness.prompts.at(-1)!, /HERON[\s\S]*go on/);
});

test("a background wake-up survives compaction, whichever comes first", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, (h) => (h.canCompact = true), { autoCompactPercent: 50 });
  // Queued while compaction runs.
  await fx.turn(harness, sessionId, "u1");
  await bridge.compactSession({ sessionId, backgroundAuto: true });
  await harness.offerContinuation(wakeUp(sessionId));
  await settle();
  await harness.runtime.finish();
  await until("the wake-up", () => harness.prompts.at(-1) === "bg task done");
  await harness.runtime.finish();
  await until("the wake-up to end", () => !bridge.hasActiveWork);

  // Queued during a turn whose end also triggers compaction, with a latch that can be claimed once.
  let claims = 0;
  await bridge.startTurn({ sessionId, text: "u2" });
  await harness.offerContinuation(
    wakeUp(sessionId, {
      dispatchIfCurrent: (effect: any) => {
        claims += 1;
        return Effect.asSome(effect);
      },
    }),
  );
  await settle();
  await harness.runtime.finish("completed", { tokenUsage: NEARLY_FULL });
  await until("the second wake-up", () => harness.prompts.at(-1) === "bg task done");
  assert.equal(claims, 1);
  await harness.runtime.finish("completed", { tokenUsage: NEARLY_FULL });
  await until("compaction after the wake-up", () => harness.prompts.at(-1) === "/compact");
});

test("forking and switching keep the MCP servers chosen in this session", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  NodeFS.writeFileSync(
    NodePath.join(fx.root, "config", "mcp.json"),
    JSON.stringify({ mcpServers: { docs: { command: "docs-mcp", enabled: false } } }),
  );
  await fx.turn(harness, sessionId, "u1");
  await bridge.toggleMcp({ sessionId, name: "docs", enabled: true });
  const docsEnabled = async (id: string) =>
    (await bridge.listMcp({ sessionId: id })).servers.find((s) => s.name === "docs")?.enabled;
  assert.equal(await docsEnabled(sessionId), true);
  const forked = await bridge.forkSession({ sessionId, closeSource: false });
  assert.equal(await docsEnabled(forked.sessionId), true);
  const switched = await bridge.switchHarness({ sessionId, driver: "fake" });
  assert.equal(await docsEnabled(switched.sessionId), true);
});

test("a harness gets the MCP servers that are switched on while it runs", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  NodeFS.writeFileSync(
    NodePath.join(fx.root, "config", "mcp.json"),
    JSON.stringify({ mcpServers: { docs: { command: "docs-mcp", enabled: false } } }),
  );
  await fx.turn(harness, sessionId, "u1");
  await bridge.toggleMcp({ sessionId, name: "docs", enabled: false });
  await fx.turn(harness, sessionId, "u2");
  assert.equal(harness.runtimes.length, 1, "nothing changed");
  await bridge.toggleMcp({ sessionId, name: "docs", enabled: true });
  await fx.turn(harness, sessionId, "u3");
  assert.equal(harness.runtimes.length, 2, "it reads its servers when it opens the conversation");
});

test("closing a session cannot take down a newer one with the same id", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, (h) => (h.closeMs = 60));
  await fx.turn(harness, sessionId, "u1");
  const closing = bridge.closeSession(sessionId);
  await bridge.createSession({ sessionId, driver: "fake", cwd: "/tmp", headless: true });
  await bridge.startTurn({ sessionId, text: "still here" });
  bridge.subscribeCommand("client-new", sessionId, "cmd-new");
  const statusBefore = fx.of("session.status").length;
  await closing;
  // The old close must not overwrite the replacement session's status with "cold" or drop its subscribers.
  const lateStatuses = fx.of("session.status").slice(statusBefore);
  assert.ok(!lateStatuses.some((s) => s.harnessState === "cold"), `unexpected cold status: ${JSON.stringify(lateStatuses)}`);
  await harness.runtime.emit({ type: "command_output.delta", threadId: `thread:${sessionId}`, itemId: "cmd-new", chunk: "alive\n" });
  await until("command output on replacement session", () =>
    fx.of("command_output.frame").some((f) => String(f.text).includes("alive")),
  );
  assert.equal(harness.prompts.at(-1), "still here");
});

test("a chatty subagent keeps a bounded transcript, and its own log file is left alone", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  await harness.runtime.emit({
    type: "subagent.updated",
    threadId: `thread:${sessionId}`,
    subagent: { id: "sa-1", threadId: `thread:${sessionId}`, childThreadId: "child-1", title: "scan", status: "running" },
  });
  for (let i = 0; i < 260; i += 1) {
    await harness.runtime.emit({ type: "command_output.delta", threadId: "child-1", itemId: `c${i}`, chunk: `out ${i}\n` });
  }
  const snap = () => bridge.listExternalSubagents({ sessionId }).subagents[0];
  await until("the last command", () => JSON.stringify(snap()?.entries ?? []).includes("out 259"));
  // Wait for the persisted subagent log (which writes all retained entries, not the 80-entry snapshot slice)
  // to verify the 200-entry retention cap actually evicted early entries.
  const logPath = snap()?.logPath;
  assert.ok(logPath, "expected managed subagent log file");
  await until("flushed subagent transcript", () => {
    try {
      return NodeFS.readFileSync(logPath, "utf8").includes("out 259");
    } catch {
      return false;
    }
  });
  const transcript = NodeFS.readFileSync(logPath, "utf8");
  assert.ok(!transcript.includes("out 0\n"), "earliest entries should be evicted past the 200-entry cap");
  assert.ok(transcript.includes("out 259"), "latest entry must be retained");

  const log = NodePath.join(fx.root, "theirs.log");
  NodeFS.writeFileSync(log, "keep me");
  bridge.upsertExternalSubagent({ sessionId, subagentId: "ext", logPath: log });
  await bridge.closeSession(sessionId);
  assert.equal(NodeFS.readFileSync(log, "utf8"), "keep me");
});

test("child subagent provider turns and terminal events never end the parent turn or shift rewind", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1", uiTurn: 1 });
  await until("root provider turn", () => harness.runtime.active !== null);
  await settle();
  // Emit child subagent provider turn + terminal event with a different providerThreadId.
  await harness.runtime.emit({
    type: "provider_turn.updated",
    providerTurn: {
      id: "child-turn-1",
      providerThreadId: "pt-child-99",
      status: "completed",
      tokenUsage: { usedTokens: 999_999, maxTokens: 1_000_000, updatedAt: "2026-01-01T00:00:00.000Z" },
    },
  });
  await harness.runtime.emit({
    type: "turn.terminal",
    providerThreadId: "pt-child-99",
    providerTurnId: "child-turn-1",
    status: "completed",
    failure: null,
  });
  await settle();
  // Parent turn must still be running and unaffected.
  assert.equal(fx.of("turn.completed").length, 0);
  const attached = (await bridge.attachSession(sessionId)).session as any;
  assert.equal(attached.isRunning, true);
  assert.notEqual(attached.usage?.tokenUsage?.usedTokens, 999_999);

  await harness.runtime.finish();
  await until("parent turn.completed", () => fx.of("turn.completed").length === 1);
  await fx.turn(harness, sessionId, "u2", { uiTurn: 2 });
  await bridge.rewindSession({ sessionId, turns: 1, totalVisibleTurns: 2 });
  assert.deepEqual(harness.rollbacks, ["turn-1"], "child turn must not shift parent providerTurns");
});

test("a crashed harness clears pending background tasks so hasActiveWork returns to false", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, {
    recoveryConfig: { autoResumeOnError: false },
  });
  await bridge.startTurn({ sessionId, text: "start server" });
  await harness.runtime.emit({
    type: "provider_thread.updated",
    threadId: `thread:${sessionId}`,
    providerThread: {
      id: "pt-1",
      appThreadId: `thread:${sessionId}`,
      providerSessionId: "psess:fake",
      nativeThreadRef: { nativeId: "native-1" },
      status: "running",
      pendingBackgroundTasks: [{ taskId: "bg-1", kind: "command", label: "dev server", awaited: true }],
    },
  });
  await until("background task tracked", () => {
    const s = fx.of("background_tasks.updated").at(-1);
    return Boolean(s && s.tasks.length === 1);
  });
  await harness.runtime.crash("harness crashed");
  await until("turn failed", () => fx.of("turn.completed").length === 1);
  assert.equal(bridge.hasActiveWork, false, "background tasks from a dead harness must not pin hasActiveWork");
  const latestBg = fx.of("background_tasks.updated").at(-1);
  assert.deepEqual(latestBg?.tasks, []);
});

test("withdrawing a prompt waiting on auto-compaction does not spawn a harness once compaction ends", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, (h) => (h.canCompact = true));
  await fx.turn(harness, sessionId, "u1");
  await bridge.compactSession({ sessionId, backgroundAuto: true });
  const withdrawn = bridge.startTurn({ sessionId, text: "do not run" });
  await settle();
  await bridge.interruptTurn({ sessionId, force: true });
  assert.equal((await withdrawn).interrupted, true);
  assert.equal(harness.runtimes.length, 1, "withdrawn start must not open a new runtime after force stop");
  assert.deepEqual(harness.prompts, ["u1", "/compact"]);
});

test("session.attach reports isRunning true while a turn is still opening its harness", async (t) => {
  const { harness, bridge, sessionId } = await setup(t, (h) => {
    h.openStarted = Promise.withResolvers<void>();
    h.openGate = Promise.withResolvers<void>();
  });
  const start = bridge.startTurn({ sessionId, text: "opening" });
  await harness.openStarted!.promise;
  const attached = (await bridge.attachSession(sessionId)).session as any;
  assert.equal(attached.isRunning, true);
  harness.openGate!.resolve();
  await start;
});

test("subscribing twice to a command's output does not duplicate it", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  const output = (chunk: string) =>
    harness.runtime.emit({ type: "command_output.delta", threadId: `thread:${sessionId}`, itemId: "c1", chunk });
  await output("one\n");
  await settle();
  bridge.subscribeCommand("client", sessionId, "c1");
  await output("two\n");
  await settle();
  bridge.subscribeCommand("client", sessionId, "c1");
  await output("three\n");
  await new Promise((r) => setTimeout(r, 300));
  let text = "";
  for (const frame of fx.of("command_output.frame")) {
    text = frame.kind === "replace" ? frame.text : text + frame.text;
  }
  assert.equal(text, "one\ntwo\nthree\n");
});

test("a command of the harness goes out as it is, and what we have to say waits for the next prompt", async (t) => {
  const listsContext = (h: FakeHarness) => void (h.commands = [{ name: "context" }]);
  const { harness, fx, sessionId } = await setup(t, listsContext, { headless: false });
  await fx.turn(harness, sessionId, "//context");
  await fx.turn(harness, sessionId, "/context all");
  assert.deepEqual(harness.prompts, ["/context", "/context all"]);
  assert.deepEqual(harness.modeNotes, [null, null]);
  assert.equal(fx.of("turn.started")[0].text, "//context", "the user sees what they typed");

  await fx.turn(harness, sessionId, "hello");
  assert.equal(harness.prompts.at(-1), "hello");
  assert.notEqual(harness.modeNotes.at(-1), null);
});

test("a command of the harness does not go into a running turn", async (t) => {
  const { harness, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "work" });
  await settle();
  await assert.rejects(bridge.steerTurn({ sessionId, text: "//context" }), /when the turn finishes/);
  assert.deepEqual(harness.steers, []);
});

const usage = (usedTokens: number, maxTokens = 1_000_000) => ({ usedTokens, maxTokens, updatedAt: "2026-01-01T00:00:00.000Z" });
const COPY = { nativeThreadId: "copy", sourceNativeThreadId: "native-1", cutPoint: "m1", afterTokenCount: 9_000, tokensAtCut: 280_000 };
const compactions = (fx: BridgeFixture) =>
  fx.of("tool.updated").filter((p) => p.summary.actionKind === "compaction" && p.summary.status === "completed").length;
/** The size that the user sees last: a number, null when unknown. */
const shownSize = (fx: BridgeFixture) =>
  fx.of("usage.updated").map((p) => p.tokenUsage?.usedTokens).filter((used) => used !== undefined).at(-1);

test("the context is compacted where the harness would do it, if that is before the user's part of the window", async (t) => {
  const { harness, fx, sessionId } = await setup(t, (h) => {
    h.canCompact = true;
    h.prepare = async () => COPY;
    h.compactionPoint = 367_000;
  });
  // Far from 70% of the window, and also from three quarters of Claude's own point.
  await fx.turn(harness, sessionId, "u1", { usage: usage(250_000) });
  await until("the harness's own point", () => fx.of("usage.updated").at(-1).tokenUsage?.autoCompactThreshold === 367_000);
  await settle();
  assert.equal(harness.prepared, 0);
  await fx.turn(harness, sessionId, "u2", { usage: usage(280_000) });
  await until("a copy", () => harness.prepared === 1);
  await settle();
  assert.equal(harness.applied, 0, "ready, but not due");
  await fx.turn(harness, sessionId, "u3", { usage: usage(290_000) });
  await settle();
  assert.equal(harness.applied, 0);

  // Due, so the copy takes over without waiting for a prompt.
  await fx.turn(harness, sessionId, "u4", { usage: usage(368_000) });
  await until("the copy to take over", () => harness.applied === 1);
  await settle();
  assert.equal(harness.prepared, 1, "one summary was paid");
  assert.equal(compactions(fx), 1, "the user sees it");
  assert.equal(shownSize(fx), null, "the old size is not shown as the new one");
  assert.deepEqual(harness.prompts, ["u1", "u2", "u3", "u4"]);
  assert.equal(fx.of("session.status").at(-1).nativeThreadId, "copy-1");
});

for (const [why, configure] of [
  ["make", (h: FakeHarness) => (h.prepare = async () => null)],
  ["move to", (h: FakeHarness) => (h.refuseCopy = true)],
] as const) {
  test(`a harness that cannot ${why} a copy compacts the conversation itself`, async (t) => {
    const { harness, fx, sessionId } = await setup(
      t,
      (h) => {
        h.canCompact = true;
        h.prepare = async () => COPY;
        configure(h);
      },
      { autoCompactPercent: 70 },
    );
    await fx.turn(harness, sessionId, "u1", { usage: usage(720_000) });
    await until("compaction", () => harness.prompts.at(-1) === "/compact");
    await harness.runtime.finish("completed", { tokenUsage: usage(60_000) });
    await until("the end of it", () => compactions(fx) === 1);
    assert.equal(harness.prepared, 1, "tried once");
    assert.equal(shownSize(fx), 60_000);
  });
}

test("a harness with nothing to copy yet is asked again after the next turn, one that failed is not", async (t) => {
  const { harness, fx, sessionId } = await setup(
    t,
    (h) => {
      h.canCompact = true;
      h.prepare = async () => null;
    },
    { autoCompactPercent: 70 },
  );
  const turn = async (text: string, size: number) => {
    await fx.turn(harness, sessionId, text, { usage: usage(size) });
    await settle();
    return harness.prepared;
  };
  assert.equal(await turn("u1", 540_000), 1);
  harness.prepare = () => Promise.reject(new Error("no summary"));
  assert.equal(await turn("u2", 550_000), 2);
  harness.prepare = async () => COPY;
  assert.equal(await turn("u3", 560_000), 2);
  assert.deepEqual(harness.prompts, ["u1", "u2", "u3"], "not due yet, so nothing is compacted in place either");
});

test("a command that outlives its turn is in the list until it ends", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "start server" });
  const item = (status: string) =>
    harness.runtime.emit({
      type: "turn_item.updated",
      turnItem: { id: "cmd-1", threadId: `thread:${sessionId}`, type: "command_execution", input: "npm run dev", status },
    });
  await item("running");
  await harness.runtime.finish();
  await until("the end of the turn", () => fx.of("turn.completed").length === 1);
  assert.deepEqual(fx.of("turn.completed")[0].backgroundTasks.map((task: any) => task.command), ["npm run dev"]);
  assert.equal(bridge.hasActiveWork, true);
  await item("completed");
  await until("its end", () => !bridge.hasActiveWork);
  assert.deepEqual(fx.of("background_tasks.updated").at(-1).tasks, []);
});

test("a stopped task does not come back when the harness lists it once more", async (t) => {
  const stopped: Array<string> = [];
  const { harness, fx, bridge, sessionId } = await setup(t, (h) => (h.stopTask = (id) => void stopped.push(id)));
  await bridge.startTurn({ sessionId, text: "start both" });
  const { providerThread } = harness.runtime.active!.input;
  const pendingBackgroundTasks = ["b1", "b2"].map((taskId) => ({ taskId, kind: "command", description: taskId }));
  const list = () => harness.runtime.emit({ type: "provider_thread.updated", providerThread: { ...providerThread, pendingBackgroundTasks } });
  await list();
  await harness.runtime.finish();
  await until("the end of the turn", () => fx.of("turn.completed").length === 1);
  assert.deepEqual(await bridge.stopBackgroundTask({ sessionId, taskId: "b1" }), { ok: true, method: "stopTask" });
  await list();
  await settle();
  assert.deepEqual(stopped, ["b1"]);
  assert.equal(harness.interrupts, 0, "the harness is not restarted");
  assert.deepEqual(fx.of("provider_thread.updated").at(-1).backgroundTasks.map((task: any) => task.taskId), ["b2"]);
});

test("a copy waits while something runs in the background", async (t) => {
  const { harness, fx, sessionId } = await setup(
    t,
    (h) => {
      h.canCompact = true;
      h.prepare = async () => COPY;
    },
    { autoCompactPercent: 70 },
  );
  const { active } = (await fx.bridge.startTurn({ sessionId, text: "u1" }), await until("it", () => harness.runtime.active !== null), harness.runtime);
  const task = { id: "b1", taskId: "b1", kind: "command", title: "tail", status: "running" };
  await harness.runtime.emit({
    type: "provider_thread.updated",
    providerThread: { ...active!.input.providerThread, pendingBackgroundTasks: [task] },
  });
  await harness.runtime.finish("completed", { tokenUsage: usage(720_000) });
  await until("a copy", () => harness.prepared === 1);
  await settle();
  assert.equal(harness.applied, 0);
  assert.deepEqual(harness.prompts, ["u1"]);
});

test("a compaction that leaves too much is not repeated after every turn", async (t) => {
  const { harness, fx, sessionId } = await setup(t, (h) => (h.canCompact = true), { autoCompactPercent: 20 });
  const compacting = () => harness.prompts.filter((p) => p === "/compact").length;
  await fx.turn(harness, sessionId, "u1", { usage: usage(50_000, 200_000) });
  await until("compaction", () => compacting() === 1);
  // The size it reports counts the summary's own request, as Antigravity's does.
  await harness.runtime.finish("completed", { tokenUsage: usage(52_000, 200_000) });
  await settle();
  for (const [text, size, times] of [["u2", 45_000, 1], ["u3", 54_000, 1], ["u4", 63_000, 2]] as const) {
    await fx.turn(harness, sessionId, text, { usage: usage(size, 200_000) });
    await settle();
    assert.equal(compacting(), times, `after ${text}`);
  }
});

test("a compaction that shows only in the size after the next turn does not put off the one after it", async (t) => {
  const { harness, fx, sessionId } = await setup(t, (h) => (h.canCompact = true), { autoCompactPercent: 70 });
  const compacting = () => harness.prompts.filter((p) => p === "/compact").length;
  await fx.turn(harness, sessionId, "u1", { usage: usage(145_000, 200_000) });
  await until("compaction", () => compacting() === 1);
  await harness.runtime.finish("completed", { tokenUsage: usage(145_000, 200_000) });
  await settle();
  for (const [text, size, times] of [["u2", 20_000, 1], ["u3", 139_000, 1], ["u4", 141_000, 2]] as const) {
    await fx.turn(harness, sessionId, text, { usage: usage(size, 200_000) });
    await settle();
    assert.equal(compacting(), times, `after ${text}`);
  }
});

test("a plan is shown as a plan, and not as steps too", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "plan it" });
  await until("the provider turn", () => harness.runtime.active !== null);
  const { input, id } = harness.runtime.active!;
  const step = (turnItem: Record<string, unknown>) =>
    harness.runtime.emit({
      type: "turn_item.updated",
      turnItem: { threadId: input.threadId, providerThreadId: input.providerThread.id, providerTurnId: id, ...turnItem },
    });
  await step({ id: "t1", type: "dynamic_tool", toolName: "ExitPlanMode", status: "failed", input: {} });
  await step({ id: "p1", type: "proposed_plan", status: "completed", markdown: "1. Do it" });
  await step({ id: "t2", type: "dynamic_tool", toolName: "Lookup", status: "completed", input: {} });
  await harness.runtime.finish("completed");
  await until("turn.completed", () => fx.of("turn.completed").length === 1);
  assert.deepEqual(fx.of("tool.updated").map((p) => p.itemId ?? p.summary.itemId ?? p.summary.id), ["t2"]);
});

test("a compaction whose result the harness does not tell leaves the size unknown until the next turn", async (t) => {
  const { harness, fx, sessionId } = await setup(t, (h) => (h.canCompact = true), { autoCompactPercent: 70 });
  await fx.turn(harness, sessionId, "u1", { usage: usage(720_000) });
  await until("compaction", () => harness.runtime.active !== null && harness.prompts.at(-1) === "/compact");
  const { input, id } = harness.runtime.active!;
  // Antigravity's last size is that of the request for the summary.
  await harness.runtime.emit({
    type: "provider_thread.updated",
    providerThread: { ...input.providerThread, contextUsage: usage(730_000) },
  });
  await harness.runtime.emit({
    type: "turn_item.updated",
    turnItem: {
      id: "c1", type: "compaction", status: "completed", title: "Context compacted",
      threadId: input.threadId, providerThreadId: input.providerThread.id, providerTurnId: id,
    },
  });
  await harness.runtime.finish("completed", { turnTokenUsage: { inputTokens: 730_000, outputTokens: 900 } });
  await until("the end of it", () => fx.of("turn.completed").at(-1).isBackgroundCompaction === true);
  await settle();
  assert.equal(compactions(fx), 1);
  assert.equal(shownSize(fx), null);
  await fx.turn(harness, sessionId, "u2", { usage: usage(40_000) });
  assert.equal(shownSize(fx), 40_000);
  assert.equal(harness.prompts.at(-1), "u2");
});

test("Claude uses its own native background compaction instead of upstream fork-compaction or client /compact", async (t) => {
  const harness = new FakeHarness("claudeAgent");
  harness.canCompact = true;
  harness.prepare = async () => COPY;
  harness.compactionPoint = 367_000;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const created = await fx.bridge.createSession({
    driver: "claudeAgent",
    cwd: "/tmp",
    headless: true,
    backgroundCompactionEnabled: true,
    autoCompactPercent: 70,
  });
  assert.equal(created.compactionMode, "native_background");
  await fx.turn(harness, created.sessionId, "u1", { usage: usage(400_000) });
  await settle();
  assert.equal(
    harness.lastOpenBackgroundCompaction,
    false,
    "ClaudeAdapter receives backgroundCompaction=false so it never disables Claude's native precompute",
  );
  assert.equal(harness.prepared, 0, "bridge never forks/prepares compaction on Claude");
  assert.deepEqual(harness.prompts, ["u1"], "bridge never injects /compact turns on Claude");
  const ctx = fx.bridge.inspectSessionContext(created.sessionId);
  assert.equal(ctx.compactionMode, "native_background");
  assert.equal(ctx.claudeNativeSettings?.precomputeCompactionEnabled, true);
  assert.equal(ctx.claudeNativeSettings?.autoCompactWindow, 733_000);
});

test("Codex uses its own native async compaction and never gets client /compact turns", async (t) => {
  const harness = new FakeHarness("codex");
  harness.canCompact = true;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const created = await fx.bridge.createSession({
    driver: "codex",
    cwd: "/tmp",
    headless: true,
    backgroundCompactionEnabled: true,
    autoCompactPercent: 70,
  });
  assert.equal(created.compactionMode, "native_background");
  await fx.turn(harness, created.sessionId, "u1", { usage: usage(800_000) });
  await settle();
  assert.equal(harness.lastOpenBackgroundCompaction, true);
  assert.deepEqual(harness.prompts, ["u1"], "bridge never injects /compact turns on Codex");
});

test("Pi prepared fallback keeps its copy installed without discarding or forcing /compact", async (t) => {
  const harness = new FakeHarness("pi");
  harness.canCompact = true;
  harness.prepare = async () => COPY;
  harness.noApply = true;
  harness.compactionPoint = 367_000;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const created = await fx.bridge.createSession({
    driver: "pi",
    cwd: "/tmp",
    headless: true,
    backgroundCompactionEnabled: true,
  });
  assert.equal(created.compactionMode, "prepared_fallback");
  await fx.turn(harness, created.sessionId, "u1", { usage: usage(300_000) });
  await until("Pi prepares copy", () => harness.prepared === 1);
  await fx.turn(harness, created.sessionId, "u2", { usage: usage(370_000) });
  await settle();
  assert.equal(harness.discarded, 0, "bridge must not discard Pi's extension-installed summary");
  assert.deepEqual(harness.prompts, ["u1", "u2"], "bridge must not force a blocking /compact on Pi");
});

test("Pi honors an explicit user auto-compaction threshold by compacting between turns", async (t) => {
  const harness = new FakeHarness("pi");
  harness.canCompact = true;
  harness.prepare = async () => COPY;
  harness.noApply = true;
  harness.compactionPoint = 367_000;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const created = await fx.bridge.createSession({
    driver: "pi",
    cwd: "/tmp",
    headless: true,
    backgroundCompactionEnabled: true,
  });
  await fx.bridge.setCompactionConfig({ sessionId: created.sessionId, autoCompactTokens: 20_000 });
  await fx.turn(harness, created.sessionId, "u1", { usage: usage(25_000) });
  await until("Pi compacts at explicit threshold", () => harness.prompts.includes("/compact"));
  assert.deepEqual(harness.prompts, ["u1", "/compact"]);
});

test("OpenCode 2 leaves Auto native but honors an explicit user compaction threshold", async (t) => {
  const harness = new FakeHarness("opencode");
  harness.canCompact = true;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const created = await fx.bridge.createSession({
    driver: "opencode",
    cwd: "/tmp",
    headless: true,
    backgroundCompactionEnabled: true,
  });
  assert.equal(created.compactionMode, "native_background");
  await fx.turn(harness, created.sessionId, "u1", { usage: usage(100_000) });
  await settle();
  assert.deepEqual(harness.prompts, ["u1"], "default Auto leaves OpenCode 2 native background compaction alone");
  await fx.bridge.setCompactionConfig({ sessionId: created.sessionId, autoCompactTokens: 20_000 });
  await fx.turn(harness, created.sessionId, "u2", { usage: usage(25_000) });
  await until("OpenCode 2 compacts at explicit threshold", () => harness.prompts.includes("/compact"));
  assert.deepEqual(harness.prompts, ["u1", "u2", "/compact"]);
  await harness.runtime.finish("completed", { tokenUsage: usage(25_000) });
  await until("completed OpenCode 2 compact turn reports compaction", () => compactions(fx) === 1);
  assert.equal(shownSize(fx), null, "pre-compaction input size is cleared until next turn");
});

test("reopening the same sessionId uses a fresh runNonce so prompt IDs never collide", async (t) => {
  const harness = new FakeHarness("opencode");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  await fx.bridge.createSession({ sessionId: "same-sid", driver: "opencode", cwd: "/tmp", headless: true });
  await fx.turn(harness, "same-sid", "first");
  const firstRunId = fx.of("turn.started").at(-1)?.runId;
  await fx.bridge.closeSession("same-sid");
  await fx.bridge.createSession({ sessionId: "same-sid", driver: "opencode", cwd: "/tmp", headless: true });
  await fx.turn(harness, "same-sid", "second");
  const secondRunId = fx.of("turn.started").at(-1)?.runId;
  assert.ok(firstRunId && secondRunId);
  assert.notEqual(firstRunId, secondRunId, "reopened session must not reuse the earlier runId/attemptId");
});

test("native_auto_only harness with default Auto threshold leaves native auto-compaction untouched", async (t) => {
  const harness = new FakeHarness("cursor");
  harness.canCompact = true;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const created = await fx.bridge.createSession({
    driver: "cursor",
    cwd: "/tmp",
    headless: true,
    backgroundCompactionEnabled: true,
  });
  assert.equal(created.compactionMode, "native_auto_only");
  await fx.turn(harness, created.sessionId, "u1", { usage: usage(850_000) });
  await settle();
  assert.deepEqual(harness.prompts, ["u1"], "Auto threshold does not inject blocking /compact turns");
});

test("multi-client subscribeCommand unicasts frames per client without duplicating output", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  const output = (chunk: string) =>
    harness.runtime.emit({ type: "command_output.delta", threadId: `thread:${sessionId}`, itemId: "c1", chunk });
  await output("one\n");
  await settle();
  bridge.subscribeCommand("client-A", sessionId, "c1");
  await output("two\n");
  await settle();
  bridge.subscribeCommand("client-B", sessionId, "c1");
  await output("three\n");
  await new Promise((r) => setTimeout(r, 250));

  for (const cid of ["client-A", "client-B"]) {
    let text = "";
    const frames = fx.events.filter((e) => e.event === "command_output.frame" && e.targetClientId === cid);
    assert.ok(frames.length > 0, `${cid} should receive unicast frames`);
    for (const f of frames) {
      text = f.payload.kind === "replace" ? f.payload.text : text + f.payload.text;
    }
    assert.equal(text, "one\ntwo\nthree\n", `${cid} text must not be duplicated`);
  }
});

test("Codex busy setCompactionConfig defers unload/resume until idle, and failed resume clears providerSessionId", async (t) => {
  const harness = new FakeHarness("codex");
  harness.shared = true;
  const fx = new BridgeFixture(harness);
  t.after(async () => {
    const disposing = fx.dispose();
    // Unblock any shared-runtime unloadThread invoked during session close.
    const iv = setInterval(() => {
      while (harness.unloads.length > 0) harness.unloads.shift()!();
    }, 5);
    try {
      await disposing;
    } finally {
      clearInterval(iv);
    }
  });

  const { sessionId } = await fx.bridge.createSession({
    driver: "codex",
    cwd: "/tmp",
    headless: true,
    backgroundCompactionEnabled: true,
  });
  await fx.bridge.startTurn({ sessionId, text: "u1" });
  await until("turn active", () => harness.runtime.active !== null);

  // Change compaction config while busy: must NOT unload mid-turn, must defer via dirty flag.
  await fx.bridge.setCompactionConfig({ sessionId, autoCompactPercent: 60 });
  assert.equal(harness.unloads.length, 0);

  // Finish the turn: deferred unload triggers once idle!
  await harness.runtime.finish();
  await until("deferred unload triggered", () => harness.unloads.length === 1);

  // Simulate resumeThread failing after unload: next turn must re-resume cleanly.
  harness.failResume = true;
  harness.unloads.shift()!();
  await until("failed resume attempted", () => harness.resumes === 1);
  await settle();

  harness.failResume = false;
  await fx.turn(harness, sessionId, "u2");
  assert.equal(harness.resumes, 2, "cleared providerSessionId forces a clean re-resume on next turn");
});

test("Claude idleCompactionMode syncs to ServerSettings and resetting autoCompactPercent to Auto recycles runtime", async (t) => {
  const harness = new FakeHarness("claudeAgent");
  harness.contextWindow = 200_000;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());

  const { sessionId } = await fx.bridge.createSession({
    driver: "claudeAgent",
    cwd: "/tmp",
    headless: true,
    autoCompactPercent: 70,
  });
  await fx.turn(harness, sessionId, "u1");
  await fx.bridge.setCompactionConfig({ sessionId, idleCompactionMode: "off" });
  await settle();
  const settings = await Effect.runPromise(
    Effect.gen(function* () {
      const svc = yield* ServerSettings.ServerSettingsService;
      return yield* svc.getSettings;
    }).pipe(Effect.provide(harness.services as any)) as Effect.Effect<any, never, never>,
  );
  assert.equal(settings.idleCompaction, "off");

  // Resetting autoCompactPercent back to Auto (null) after opening with a custom window
  // recycles the idle Claude runtime cleanly so CLAUDE_CODE_AUTO_COMPACT_WINDOW is cleared on next turn.
  const closedBefore = harness.closed;
  await fx.bridge.setCompactionConfig({ sessionId, autoCompactPercent: null });
  assert.equal(harness.closed, closedBefore + 1, "idle Claude runtime must recycle when resetting custom window to Auto");
});

test("McpEndpoint.close() during pending listen closes immediately without leaking", async () => {
  const ep = new McpEndpoint({
    sessionOf: () => undefined,
    listTools: () => [],
    callTool: async () => ({}),
  });
  const pendingUrl = ep.url();
  await ep.close();
  await assert.rejects(pendingUrl, /closed/);
  assert.equal(ep.boundUrl(), null);
  await assert.rejects(ep.url(), /closed/);
});

test("ItemDetails.clear() resets internal character accounting", () => {
  const cache = new ItemDetails();
  const big = { id: "a", text: "x".repeat(MAX_ITEM_CHARS) } as any;
  cache.set("a", big);
  assert.equal(cache.size, 1);
  cache.clear();
  assert.equal(cache.size, 0);
  cache.set("b", { id: "b", text: "small" } as any);
  cache.set("c", { id: "c", text: "small2" } as any);
  assert.equal(cache.size, 2, "items must not be prematurely evicted after clear()");
});

function initTempGitRepo(t: TestContext): string {
  const repo = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-bridge-rb-"));
  t.after(() => NodeFS.rmSync(repo, { recursive: true, force: true }));
  const env = {
    ...process.env,
    GIT_AUTHOR_NAME: "Test",
    GIT_AUTHOR_EMAIL: "test@example.com",
    GIT_COMMITTER_NAME: "Test",
    GIT_COMMITTER_EMAIL: "test@example.com",
  };
  execFileSync("git", ["init", "-q"], { cwd: repo, env });
  execFileSync("git", ["config", "user.name", "Test"], { cwd: repo, env });
  execFileSync("git", ["config", "user.email", "test@example.com"], { cwd: repo, env });
  NodeFS.writeFileSync(NodePath.join(repo, "app.txt"), "base\n");
  execFileSync("git", ["add", "."], { cwd: repo, env });
  execFileSync("git", ["commit", "-q", "-m", "init"], { cwd: repo, env });
  return repo;
}

test("session.rewind without rollbackFiles preserves files; rollbackFiles: true restores workspace and conversation", async (t) => {
  const repo = initTempGitRepo(t);
  // Pre-turn uncommitted edit
  NodeFS.writeFileSync(NodePath.join(repo, "app.txt"), "uncommitted-before-t1\n");
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, { cwd: repo });

  // Turn 1 modifies app.txt and creates t1.txt
  await bridge.startTurn({ sessionId, text: "turn 1", uiTurn: 1 });
  NodeFS.writeFileSync(NodePath.join(repo, "app.txt"), "after-t1\n");
  NodeFS.writeFileSync(NodePath.join(repo, "t1.txt"), "from-t1\n");
  await harness.runtime.finish("completed");
  await until("t1 done", () => fx.of("turn.completed").length === 1);

  // Turn 2 modifies app.txt and creates t2.txt
  await bridge.startTurn({ sessionId, text: "turn 2", uiTurn: 2 });
  NodeFS.writeFileSync(NodePath.join(repo, "app.txt"), "after-t2\n");
  NodeFS.writeFileSync(NodePath.join(repo, "t2.txt"), "from-t2\n");
  await harness.runtime.finish("completed");
  await until("t2 done", () => fx.of("turn.completed").length === 2);

  // Conversation-only rewind (default) leaves files completely untouched
  const convOnly = await bridge.rewindSession({ sessionId, turns: 1, totalVisibleTurns: 2 });
  assert.equal(convOnly.ok, true);
  assert.equal(convOnly.message, undefined);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "app.txt"), "utf8"), "after-t2\n");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "t2.txt")), true);

  // Now rollbackFiles: true to before turn 1 restores uncommitted pre-turn app.txt and removes t1.txt + t2.txt
  const full = await bridge.rewindSession({
    sessionId,
    turns: 1,
    totalVisibleTurns: 1,
    rollbackFiles: true,
    includeOutsideRepo: false,
  });
  assert.equal(full.ok, true);
  assert.equal(full.remainingTurns, 0);
  assert.match(full.message ?? "", /Rolled back 3 files/i);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "app.txt"), "utf8"), "uncommitted-before-t1\n");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "t1.txt")), false);
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "t2.txt")), false);
});

test("session.rewind with rollbackFiles: true fails preflight without mutating conversation when snapshot is missing", async (t) => {
  const repo = initTempGitRepo(t);
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, {
    cwd: repo,
    nativeThreadId: "from-disk",
  });
  // Daemon only observed turn 3, not turn 1 or 2
  await fx.turn(harness, sessionId, "u3", { uiTurn: 3 });
  NodeFS.writeFileSync(NodePath.join(repo, "app.txt"), "edited-in-t3\n");

  const res = await bridge.rewindSession({
    sessionId,
    turns: 2,
    totalVisibleTurns: 3,
    rollbackFiles: true,
  });
  assert.equal(res.ok, false);
  assert.match(res.message ?? "", /no pre-turn snapshot/i);
  assert.equal(harness.rollbacks.length, 0, "conversation must not be rewound on preflight failure");
  assert.equal(harness.closed, 0, "harness must not be reseeded on preflight failure");
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "app.txt"), "utf8"), "edited-in-t3\n");
});

test("session.rewind with rollbackFiles: true refuses while a turn is active", async (t) => {
  const repo = initTempGitRepo(t);
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, { cwd: repo });
  await bridge.startTurn({ sessionId, text: "busy", uiTurn: 1 });
  NodeFS.writeFileSync(NodePath.join(repo, "app.txt"), "mid-turn\n");

  const res = await bridge.rewindSession({
    sessionId,
    turns: 1,
    totalVisibleTurns: 1,
    rollbackFiles: true,
  });
  assert.equal(res.ok, false);
  assert.match(res.message ?? "", /active turn/i);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "app.txt"), "utf8"), "mid-turn\n");

  await harness.runtime.finish("completed");
  await until("busy turn done", () => fx.of("turn.completed").length === 1);
});

test("session.rewind with rollbackFiles: true respects includeOutsideRepo for observed file_change items", async (t) => {
  const repo = initTempGitRepo(t);
  const outsideDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-bridge-out-"));
  t.after(() => NodeFS.rmSync(outsideDir, { recursive: true, force: true }));
  const outsideFile = NodePath.join(outsideDir, "ext.txt");
  NodeFS.writeFileSync(outsideFile, "outside-before\n");

  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, { cwd: repo });

  // Turn 1 edits outsideFile and emits a file_change item with oldStr/newStr
  await bridge.startTurn({ sessionId, text: "edit outside", uiTurn: 1 });
  const threadId = harness.runtime.active!.input.threadId;
  NodeFS.writeFileSync(outsideFile, "outside-after\n");
  await harness.runtime.emit({
    type: "turn_item.updated",
    threadId,
    turnItem: {
      id: "fc-out-1",
      threadId,
      type: "file_change",
      status: "completed",
      fileName: outsideFile,
      oldStr: "outside-before",
      newStr: "outside-after",
    },
  });
  await harness.runtime.finish("completed");
  await until("out turn done", () => fx.of("turn.completed").length === 1);

  const res = await bridge.rewindSession({
    sessionId,
    turns: 1,
    totalVisibleTurns: 1,
    rollbackFiles: true,
    includeOutsideRepo: true,
  });
  assert.equal(res.ok, true);
  assert.equal(res.filesOk, true);
  assert.equal(NodeFS.readFileSync(outsideFile, "utf8"), "outside-before\n");
  assert.match(res.message ?? "", /outside repo/i);
});

test("session.rewind with rollbackFiles: true surfaces partial file errors with ok: true, filesOk: false, and Warning prefix", async (t) => {
  const repo = initTempGitRepo(t);
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, { cwd: repo });

  await bridge.startTurn({ sessionId, text: "replace file with dir", uiTurn: 1 });
  NodeFS.unlinkSync(NodePath.join(repo, "app.txt"));
  NodeFS.mkdirSync(NodePath.join(repo, "app.txt"));
  NodeFS.writeFileSync(NodePath.join(repo, "app.txt", "nested.txt"), "keep\n");
  await harness.runtime.finish("completed");
  await until("turn done", () => fx.of("turn.completed").length === 1);

  const res = await bridge.rewindSession({
    sessionId,
    turns: 1,
    totalVisibleTurns: 1,
    rollbackFiles: true,
  });
  assert.equal(res.ok, true);
  assert.equal(res.filesOk, false);
  assert.match(res.message ?? "", /^Warning: conversation rewound, but 1 file failed to roll back/i);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "app.txt", "nested.txt"), "utf8"), "keep\n");
});

test("startTurn, resumeTurn, and concurrent rewind are rejected while rewind preflight is pending, and released after success or failure", async (t) => {
  const repo = initTempGitRepo(t);
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, { cwd: repo });

  await fx.turn(harness, sessionId, "first", { uiTurn: 1 });
  const t1File = NodePath.join(repo, "t1.txt");
  NodeFS.writeFileSync(t1File, "created-in-t1\n");

  const proto = SessionFileRollbackStore.prototype;
  const origPreflight = proto.preflightRollback;
  const entered = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  t.mock.method(
    proto,
    "preflightRollback",
    async function (this: SessionFileRollbackStore, turn: number) {
      entered.resolve();
      await release.promise;
      return origPreflight.call(this, turn);
    },
    { times: 1 },
  );

  const rewindPromise = bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
  await entered.promise;
  try {
    await assert.rejects(
      bridge.startTurn({ sessionId, text: "second", uiTurn: 2 }),
      /rewind/i,
    );
    await assert.rejects(
      bridge.resumeTurn({ sessionId }),
      /rewind/i,
    );
    const secondRewind = await bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
    assert.equal(secondRewind.ok, false);
    assert.match(secondRewind.message ?? "", /rewind/i);
    assert.deepEqual(harness.prompts, ["first"], "no turn may dispatch while rewind is pending");
    assert.equal(fx.of("turn.started").length, 1);
  } finally {
    release.resolve();
  }

  const rewound = await rewindPromise;
  assert.equal(rewound.ok, true);
  assert.equal(rewound.filesOk, true);
  assert.equal(rewound.remainingTurns, 0);
  assert.equal(NodeFS.existsSync(t1File), false);

  // After a successful rewind finishes, new turns are admitted again.
  await fx.turn(harness, sessionId, "after-success", { uiTurn: 1 });
  assert.deepEqual(harness.prompts, ["first", "after-success"]);

  // Failed rewind preflight also releases the session cleanly.
  const enteredFail = Promise.withResolvers<void>();
  const releaseFail = Promise.withResolvers<void>();
  t.mock.method(
    proto,
    "preflightRollback",
    async function () {
      enteredFail.resolve();
      await releaseFail.promise;
      return { ok: false, message: "preflight blocked" };
    },
    { times: 1 },
  );

  const failedRewindPromise = bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
  await enteredFail.promise;
  try {
    await assert.rejects(
      bridge.startTurn({ sessionId, text: "blocked-during-failed-rewind", uiTurn: 2 }),
      /rewind/i,
    );
  } finally {
    releaseFail.resolve();
  }

  const failedRewind = await failedRewindPromise;
  assert.equal(failedRewind.ok, false);
  assert.match(failedRewind.message ?? "", /preflight blocked/);

  await fx.turn(harness, sessionId, "after-failure", { uiTurn: 2 });
  assert.deepEqual(harness.prompts, ["first", "after-success", "after-failure"]);
});

test("rewind is rejected during turn start and background compaction while prompts still wait for background compaction", async (t) => {
  const repo = initTempGitRepo(t);
  const { harness, fx, bridge, sessionId } = await setup(
    t,
    (h) => {
      h.canCompact = true;
      h.openStarted = Promise.withResolvers<void>();
      h.openGate = Promise.withResolvers<void>();
    },
    { cwd: repo },
  );

  // Ordering: turn starting (runtime opening) first, rewind second.
  const start1 = bridge.startTurn({ sessionId, text: "opening", uiTurn: 1 });
  await harness.openStarted!.promise;
  const duringStart = await bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
  assert.equal(duringStart.ok, false);
  assert.match(duringStart.message ?? "", /active turn/i);
  harness.openGate!.resolve();
  harness.openGate = null;
  harness.openStarted = null;
  await start1;
  await harness.runtime.finish("completed");
  await until("turn 1 done", () => fx.of("turn.completed").length === 1);

  // Background compaction running: rewind is rejected, while a user prompt waits and runs afterward.
  const compactRes = await bridge.compactSession({ sessionId, backgroundAuto: true });
  assert.equal(compactRes.ok, true);

  const duringCompact = await bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
  assert.equal(duringCompact.ok, false);
  assert.match(duringCompact.message ?? "", /active turn/i);

  const waitingPrompt = bridge.startTurn({ sessionId, text: "after-bg-compact", uiTurn: 2 });
  await settle();
  assert.deepEqual(harness.prompts, ["opening", "/compact"], "prompt waits for background compaction");

  await harness.runtime.finish("completed");
  await waitingPrompt;
  assert.deepEqual(harness.prompts, ["opening", "/compact", "after-bg-compact"]);
  await harness.runtime.finish("completed");
  await until("prompt after compaction done", () => fx.of("turn.completed").length === 3);
});

test("replacement, repeated-rewind, resume, and continuation turns keep unique execution IDs on the same open thread", async (t) => {
  const repo = initTempGitRepo(t);
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, { cwd: repo });

  const captureIds = () => {
    const input = harness.runtime.active!.input;
    return {
      threadId: input.threadId,
      runOrdinal: input.runOrdinal,
      runId: String(input.runId),
      attemptId: String(input.attemptId),
      rootNodeId: String(input.rootNodeId),
    };
  };

  const seenRunIds = new Set<string>();
  const seenAttemptIds = new Set<string>();
  const seenRootNodeIds = new Set<string>();
  const recordUnique = (label: string, ids: ReturnType<typeof captureIds>, expectedNoncePrefix: string) => {
    assert.equal(seenRunIds.has(ids.runId), false, `${label}: duplicate runId ${ids.runId}`);
    assert.equal(seenAttemptIds.has(ids.attemptId), false, `${label}: duplicate attemptId ${ids.attemptId}`);
    assert.equal(seenRootNodeIds.has(ids.rootNodeId), false, `${label}: duplicate rootNodeId ${ids.rootNodeId}`);
    assert.ok(ids.runId.startsWith(`run:${expectedNoncePrefix}:`), `${label}: runNonce changed`);
    assert.ok(ids.attemptId.startsWith(`attempt:${expectedNoncePrefix}:`), `${label}: attempt nonce changed`);
    assert.ok(ids.rootNodeId.startsWith(`node:${expectedNoncePrefix}:`), `${label}: node nonce changed`);
    seenRunIds.add(ids.runId);
    seenAttemptIds.add(ids.attemptId);
    seenRootNodeIds.add(ids.rootNodeId);
  };

  // Turn 1
  await bridge.startTurn({ sessionId, text: "turn-1", uiTurn: 1 });
  const t1 = captureIds();
  const noncePrefix = t1.runId.slice("run:".length, t1.runId.lastIndexOf(":"));
  recordUnique("turn-1", t1, noncePrefix);
  await harness.runtime.finish("completed");
  await until("t1 done", () => fx.of("turn.completed").length === 1);

  // Turn 2
  await bridge.startTurn({ sessionId, text: "turn-2", uiTurn: 2 });
  const t2 = captureIds();
  assert.equal(t2.threadId, t1.threadId);
  assert.equal(t2.runOrdinal, 2);
  recordUnique("turn-2", t2, noncePrefix);
  await harness.runtime.finish("completed");
  await until("t2 done", () => fx.of("turn.completed").length === 2);

  // Rewind turn 2 with rollbackFiles and submit replacement #1 on same open thread.
  const rw1 = await bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
  assert.equal(rw1.ok, true);
  assert.equal(rw1.mode, "native");
  assert.equal(rw1.remainingTurns, 1);

  await bridge.startTurn({ sessionId, text: "replacement-1", uiTurn: 2 });
  const rep1 = captureIds();
  assert.equal(rep1.threadId, t1.threadId, "same open provider thread preserved");
  assert.equal(rep1.runOrdinal, 2, "visible history ordinal preserved");
  recordUnique("replacement-1", rep1, noncePrefix);
  await harness.runtime.finish("completed");
  await until("rep1 done", () => fx.of("turn.completed").length === 3);

  // Repeated rewind and replacement #2 on same open thread.
  const rw2 = await bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
  assert.equal(rw2.ok, true);
  assert.equal(rw2.mode, "native");

  await bridge.startTurn({ sessionId, text: "replacement-2", uiTurn: 2 });
  const rep2 = captureIds();
  assert.equal(rep2.threadId, t1.threadId);
  assert.equal(rep2.runOrdinal, 2);
  recordUnique("replacement-2", rep2, noncePrefix);
  await harness.runtime.finish("completed");
  await until("rep2 done", () => fx.of("turn.completed").length === 4);

  // Resume after rewind also gets fresh execution IDs.
  await bridge.resumeTurn({ sessionId });
  const resumed = captureIds();
  assert.equal(resumed.threadId, t1.threadId);
  recordUnique("resume", resumed, noncePrefix);
  await harness.runtime.finish("completed");
  await until("resume done", () => fx.of("turn.completed").length === 5);

  // Continuation after rewind also gets fresh execution IDs.
  await harness.offerContinuation({
    id: "cont-after-rewind",
    threadId: t1.threadId,
    detail: "bg done",
    delivery: "message_text",
  } as any);
  await until("continuation started", () => harness.runtime.active !== null);
  const cont = captureIds();
  assert.equal(cont.threadId, t1.threadId);
  recordUnique("continuation", cont, noncePrefix);
  await harness.runtime.finish("completed");
  await until("continuation done", () => fx.of("turn.completed").length === 6);
  assert.equal(seenRunIds.size, 6);
});

/** Captures recovery timers in `[minDelayMs, maxDelayMs]` so tests can fire or assert cancellation deterministically. */
function captureRecoveryTimers(t: TestContext, minDelayMs = 20_000, maxDelayMs = 55_000) {
  const realSetTimeout = globalThis.setTimeout;
  const realClearTimeout = globalThis.clearTimeout;
  const captured: Array<{ readonly delayMs: number; cleared: boolean; fire: () => void }> = [];
  const handles = new Map<object, (typeof captured)[number]>();

  globalThis.setTimeout = ((fn: (...args: Array<any>) => void, delay?: number, ...args: Array<any>) => {
    const ms = Number(delay ?? 0);
    if (ms >= minDelayMs && ms <= maxDelayMs) {
      const entry = {
        delayMs: ms,
        cleared: false,
        fire: () => {
          if (!entry.cleared) fn(...args);
        },
      };
      const handle = { unref: () => handle, ref: () => handle };
      captured.push(entry);
      handles.set(handle, entry);
      return handle as unknown as ReturnType<typeof setTimeout>;
    }
    return realSetTimeout(fn, delay, ...args);
  }) as typeof setTimeout;

  globalThis.clearTimeout = ((handle: ReturnType<typeof setTimeout> | undefined) => {
    const entry = handle && typeof handle === "object" ? handles.get(handle) : undefined;
    if (entry) {
      entry.cleared = true;
      return;
    }
    realClearTimeout(handle);
  }) as typeof clearTimeout;

  t.after(() => {
    globalThis.setTimeout = realSetTimeout;
    globalThis.clearTimeout = realClearTimeout;
  });
  return captured;
}

async function emitAgyNetworkBanner(harness: FakeHarness, id: string) {
  await harness.runtime.emit({
    type: "turn_item.updated",
    turnItem: {
      id,
      threadId: harness.runtime.active!.input.threadId,
      type: "assistant_message",
      status: "completed",
      text: "There was a network issue connecting to the server, please try again.",
    },
  });
  await harness.runtime.finish("completed");
}

test("lowering auto-recovery retry budget updates status or cancels scheduled Antigravity retry deterministically", async (t) => {
  const timers = captureRecoveryTimers(t);

  // Case 1: Antigravity network banner schedules retry, then maxRetries=0 cancels timer before dispatch.
  {
    const harness = new FakeHarness("antigravity");
    const fx = new BridgeFixture(harness);
    t.after(() => fx.dispose());
    const cwd = NodePath.join(fx.root, "workspace");
    NodeFS.mkdirSync(cwd);
    const { sessionId } = await fx.bridge.createSession({
      driver: "antigravity",
      cwd,
      recoveryConfig: { autoResumeOnError: true, retryBaseDelayMs: 25_000 },
    });

    await fx.bridge.startTurn({ sessionId, text: "first" });
    await emitAgyNetworkBanner(harness, "agy-net-banner");
    await until("recovery scheduled", () => fx.of("turn.recovery_scheduled").length === 1);
    assert.equal(timers.length, 1);
    assert.equal(timers[0]!.cleared, false);

    const { config } = await fx.bridge.setRecoveryConfig({ sessionId, autoResumeMaxRetries: 0 });
    assert.equal(config.autoResumeMaxRetries, 0);
    assert.equal(timers[0]!.cleared, true, "recovery timer must be cancelled immediately");
    assert.equal(fx.of("turn.recovery_cleared").at(-1)?.reason, "disabled");
    assert.equal((await fx.bridge.attachSession(sessionId)).session?.pendingRecovery, null);
    timers[0]!.fire();
    assert.deepEqual(harness.prompts, ["first"]);
    assert.equal(fx.of("turn.started").length, 1);
  }

  // Case 2: Attempt 2 is pending; lowering maxRetries from 3 -> 2 updates status, then 2 -> 1 cancels as budget_exceeded.
  {
    const baseTimerCount = timers.length;
    const harness = new FakeHarness("antigravity");
    const fx = new BridgeFixture(harness);
    t.after(() => fx.dispose());
    const cwd = NodePath.join(fx.root, "workspace");
    NodeFS.mkdirSync(cwd);
    const { sessionId } = await fx.bridge.createSession({
      driver: "antigravity",
      cwd,
      recoveryConfig: { autoResumeOnError: true, autoResumeMaxRetries: 3, retryBaseDelayMs: 25_000 },
    });

    await fx.bridge.startTurn({ sessionId, text: "first" });
    await emitAgyNetworkBanner(harness, "banner-1");
    await until("attempt 1 scheduled", () => timers.length === baseTimerCount + 1);

    // Deterministically fire attempt 1 timer and fail it with another network banner.
    timers[baseTimerCount]!.fire();
    await until("attempt 1 started", () => fx.of("turn.started").length === 2);
    await emitAgyNetworkBanner(harness, "banner-2");
    await until("attempt 2 scheduled", () => timers.length === baseTimerCount + 2);
    const timer2 = timers[baseTimerCount + 1]!;
    assert.equal(timer2.cleared, false);

    // Lowering budget to 2 keeps attempt 2 armed and notifies client with updated maxAttempts.
    await fx.bridge.setRecoveryConfig({ sessionId, autoResumeMaxRetries: 2 });
    assert.equal(timer2.cleared, false);
    assert.equal(fx.of("turn.recovery_scheduled").at(-1)?.maxAttempts, 2);
    assert.equal((await fx.bridge.attachSession(sessionId)).session?.pendingRecovery?.maxAttempts, 2);

    // Lowering budget below pending attempt 2 cancels timer and notifies client.
    await fx.bridge.setRecoveryConfig({ sessionId, autoResumeMaxRetries: 1 });
    assert.equal(timer2.cleared, true);
    assert.equal(fx.of("turn.recovery_cleared").at(-1)?.reason, "budget_exceeded");
    assert.equal((await fx.bridge.attachSession(sessionId)).session?.pendingRecovery, null);
    timer2.fire();
    assert.equal(fx.of("turn.started").length, 2, "attempt 2 must not execute after lowering maxRetries to 1");
  }

  // Case 3: External settings.json change to 0 before timer fires -> re-evaluated at execution and suppressed.
  {
    const baseTimerCount = timers.length;
    const harness = new FakeHarness("antigravity");
    const fx = new BridgeFixture(harness);
    t.after(() => fx.dispose());
    const cwd = NodePath.join(fx.root, "workspace");
    NodeFS.mkdirSync(cwd);
    const { sessionId } = await fx.bridge.createSession({
      driver: "antigravity",
      cwd,
      recoveryConfig: { autoResumeOnError: true, retryBaseDelayMs: 25_000 },
    });

    await fx.bridge.startTurn({ sessionId, text: "first" });
    await emitAgyNetworkBanner(harness, "banner-disk");
    await until("disk recovery scheduled", () => timers.length === baseTimerCount + 1);

    NodeFS.writeFileSync(
      NodePath.join(fx.root, "config", "settings.json"),
      JSON.stringify({ auto_resume_max_retries: 0 }),
    );
    timers[baseTimerCount]!.fire();
    assert.equal(fx.of("turn.recovery_cleared").at(-1)?.reason, "disabled");
    assert.equal((await fx.bridge.attachSession(sessionId)).session?.pendingRecovery, null);
    assert.deepEqual(harness.prompts, ["first"]);
    assert.equal(fx.of("turn.started").length, 1);
  }

  // Case 4: usage_limit recovery with resetAt stays armed when error retries are disabled,
  // and is only cancelled when autoResumeOnUsageLimit is turned off.
  {
    const baseTimerCount = timers.length;
    const harness = new FakeHarness("fake");
    const fx = new BridgeFixture(harness);
    t.after(() => fx.dispose());
    const cwd = NodePath.join(fx.root, "workspace");
    NodeFS.mkdirSync(cwd);
    const { sessionId } = await fx.bridge.createSession({
      driver: "fake",
      cwd,
      recoveryConfig: { autoResumeOnUsageLimit: true },
    });

    await fx.bridge.startTurn({ sessionId, text: "quota-turn" });
    const resetAt = new Date(Date.now() + 30_000).toISOString();
    await harness.runtime.finish("failed", {
      failure: { class: "usage_limit", message: "Quota reached", resetAt },
    });
    await until("usage limit scheduled", () => timers.length === baseTimerCount + 1);
    const quotaTimer = timers[baseTimerCount]!;

    await fx.bridge.setRecoveryConfig({ sessionId, autoResumeOnError: false, autoResumeMaxRetries: 0 });
    assert.equal(quotaTimer.cleared, false, "usage_limit reset timer stays armed");
    assert.equal(fx.of("turn.recovery_cleared").length, 0);

    await fx.bridge.setRecoveryConfig({ sessionId, autoResumeOnUsageLimit: false });
    assert.equal(quotaTimer.cleared, true);
    assert.equal(fx.of("turn.recovery_cleared").at(-1)?.reason, "disabled");
    assert.equal((await fx.bridge.attachSession(sessionId)).session?.pendingRecovery, null);
  }
});

test("Cursor summarize without checkpoint advance rolls over to a fresh thread seeded with the summary", async (t) => {
  const harness = new FakeHarness("cursor");
  harness.canCompact = true;
  let inspected: Array<{ workspaceRef: string; agentId: string; runId?: string | null }> = [];
  const fx = BridgeFixture.withOptions(
    {
      inspectCursorCompaction: (params) => {
        inspected.push(params);
        return {
          kind: "uncommitted",
          runId: "run-sum-99",
          summary: "# Summary\nPreserved critical investigation findings.",
          checkpointBlobId: "b49fe76930ba",
        };
      },
    },
    harness,
  );
  t.after(() => fx.dispose());

  const { sessionId } = await fx.bridge.createSession({
    driver: "cursor",
    cwd: "/tmp/cursor-proj",
    headless: true,
    backgroundCompactionEnabled: true,
    autoCompactPercent: 55,
  });
  await fx.turn(harness, sessionId, "u1", { usage: usage(880_000) });
  await until("Cursor auto-compact starts", () => harness.prompts.includes("/compact"));
  assert.equal(harness.threads, 1);

  // Cursor finishes summarize without reducing token usage (checkpoint stuck at 880k).
  await harness.runtime.finish("completed", { tokenUsage: usage(880_000) });
  await until("rollover compaction reported", () => compactions(fx) === 1);

  assert.equal(inspected.length, 1);
  assert.equal(inspected[0]!.workspaceRef, "/tmp/cursor-proj");
  assert.equal(inspected[0]!.agentId, "native-1");
  assert.equal(shownSize(fx), null, "pre-compaction token size is cleared after rollover");
  const lastCompactSummary = fx
    .of("tool.updated")
    .filter((p) => p.summary.actionKind === "compaction")
    .at(-1)?.summary;
  assert.equal(lastCompactSummary?.label, "Context compacted (fresh thread)");
  const clearedThreadEvent = fx
    .of("provider_thread.updated")
    .findLast((p) => p.nativeThreadId === null);
  assert.ok(clearedThreadEvent, "provider_thread.updated clears nativeThreadId on rollover");

  // Calling /compact again before sending a message reports already-compacted cleanly.
  const again = await fx.bridge.compactSession({ sessionId });
  assert.equal(again.ok, false);
  assert.match(again.message ?? "", /already compacted/i);

  // Next user turn opens a fresh Cursor thread and passes Cursor's generated summary as handoff.
  await fx.turn(harness, sessionId, "continue fixing the bug", { usage: usage(24_000) });
  assert.equal(harness.threads, 2, "next turn opens a fresh Cursor thread");
  const nextPrompt = harness.prompts.at(-1) ?? "";
  assert.match(nextPrompt, /Preserved critical investigation findings/);
  assert.match(nextPrompt, /continue fixing the bug/);
  assert.equal(shownSize(fx), 24_000, "fresh thread reports new small context size");
});

test("Cursor native compaction that shrinks context does not roll over or inspect index.db", async (t) => {
  const harness = new FakeHarness("cursor");
  harness.canCompact = true;
  let inspectCalls = 0;
  const fx = BridgeFixture.withOptions(
    {
      inspectCursorCompaction: () => {
        inspectCalls += 1;
        return null;
      },
    },
    harness,
  );
  t.after(() => fx.dispose());

  const { sessionId } = await fx.bridge.createSession({
    driver: "cursor",
    cwd: "/tmp/cursor-native",
    headless: true,
    backgroundCompactionEnabled: true,
    autoCompactPercent: 55,
  });
  await fx.turn(harness, sessionId, "u1", { usage: usage(600_000) });
  await until("Cursor auto-compact starts", () => harness.prompts.includes("/compact"));
  await harness.runtime.finish("completed", { tokenUsage: usage(35_000) });
  await until("native compaction reported", () => compactions(fx) === 1);

  assert.equal(inspectCalls, 0, "happy path never falls back to index.db rollover");
  await fx.turn(harness, sessionId, "u2", { usage: usage(42_000) });
  assert.equal(harness.threads, 1, "continues on the same native Cursor thread");
});

test("Cursor summarize without shrink and without uncommitted summary backs off without rolling over", async (t) => {
  const harness = new FakeHarness("cursor");
  harness.canCompact = true;
  let inspectCalls = 0;
  const fx = BridgeFixture.withOptions(
    {
      inspectCursorCompaction: () => {
        inspectCalls += 1;
        return null;
      },
    },
    harness,
  );
  t.after(() => fx.dispose());

  const { sessionId } = await fx.bridge.createSession({
    driver: "cursor",
    cwd: "/tmp/cursor-noop",
    headless: true,
    backgroundCompactionEnabled: true,
    autoCompactPercent: 55,
  });
  await fx.turn(harness, sessionId, "u1", { usage: usage(600_000) });
  await until("Cursor auto-compact starts", () => harness.prompts.includes("/compact"));
  await harness.runtime.finish("completed", { tokenUsage: usage(600_000) });
  await settle();

  assert.equal(inspectCalls, 1);
  assert.equal(compactions(fx), 0, "does not falsely claim compaction succeeded");
  await fx.turn(harness, sessionId, "u2", { usage: usage(610_000) });
  assert.equal(harness.threads, 1, "stays on existing thread when no summary is available");
  assert.equal(
    harness.prompts.filter((p) => p === "/compact").length,
    1,
    "backs off via compactFloor instead of retrying immediately on every turn",
  );
});

test("Cursor uncommitted compaction rolls over end-to-end via real SQLite index.db", async (t) => {
  const homeDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-cursor-e2e-home-"));
  t.after(() => NodeFS.rmSync(homeDir, { recursive: true, force: true }));
  const workspaceRef = "/tmp/cursor-real-sqlite-workspace";
  const slug = workspaceRef
    .replace(/[^a-zA-Z0-9]/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-+|-+$/g, "");
  const sha = NodeCrypto.createHash("sha256").update(workspaceRef).digest("hex");
  const storeDir = NodePath.join(homeDir, ".cursor", "projects", slug, "sdk-agent-store", sha);
  NodeFS.mkdirSync(storeDir, { recursive: true });
  const dbPath = NodePath.join(storeDir, "index.db");
  const db = new DatabaseSync(dbPath);
  const stuckCp = JSON.stringify({
    blobId: "0f169e979b6c61ee86f5c6a8376d77cc17b495858f8da66d34a23142f74d87be",
    storeKind: "local-agent-store",
  });
  db.exec(`
    CREATE TABLE runs (
      run_id TEXT PRIMARY KEY,
      agent_id TEXT NOT NULL,
      turn_number INTEGER NOT NULL,
      status TEXT NOT NULL,
      start_checkpoint_ref_json TEXT,
      latest_checkpoint_ref_json TEXT,
      result TEXT,
      resume TEXT
    );
  `);
  db.prepare(
    "INSERT INTO runs (run_id, agent_id, turn_number, status, start_checkpoint_ref_json, latest_checkpoint_ref_json, result, resume) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
  ).run(
    "run-real-summarize-1",
    "native-1",
    63,
    "FINISHED",
    stuckCp,
    stuckCp,
    "# Summary\nProject label is ZEBRA42; checkpoint was stuck at 886k.",
    JSON.stringify({ kind: "summarize", needs: [], start: "b194c9b1" }),
  );
  db.close();

  const harness = new FakeHarness("cursor");
  harness.canCompact = true;
  const fx = BridgeFixture.withOptions(
    {
      inspectCursorCompaction: (params) => inspectCursorCompactionRun({ ...params, homeDir }),
    },
    harness,
  );
  t.after(() => fx.dispose());

  const { sessionId } = await fx.bridge.createSession({
    driver: "cursor",
    cwd: workspaceRef,
    headless: true,
    backgroundCompactionEnabled: true,
    autoCompactPercent: 55,
  });
  await fx.turn(harness, sessionId, "u1", { usage: usage(886_000) });
  await until("Cursor auto-compact starts", () => harness.prompts.includes("/compact"));
  await harness.runtime.finish("completed", { tokenUsage: usage(886_000) });
  await until("real index.db rollover reported", () => compactions(fx) === 1);

  assert.equal(shownSize(fx), null);
  assert.ok(fx.of("provider_thread.updated").some((p) => p.nativeThreadId === null));

  await fx.turn(harness, sessionId, "What is the project label?", { usage: usage(22_000) });
  assert.equal(harness.threads, 2);
  assert.match(harness.prompts.at(-1) ?? "", /Project label is ZEBRA42/);
  assert.equal(shownSize(fx), 22_000);
});

test("Antigravity handoff compacts below the 192 KB USER_INPUT cap even on 1M-context models", async (t) => {
  const harness = new FakeHarness("antigravity");
  harness.contextWindow = 1_048_576;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());

  // Build a ~280 KB conversation (larger than Antigravity's 192 KB USER_INPUT limit,
  // far smaller than Gemini's ~2.4 MB context-window handoff limit).
  const bigHistory = Array.from(
    { length: 28 },
    (_, i) =>
      `## Turn ${i + 1}\n\nUser: step ${i + 1}\n\nTool: python3 -c '${"x".repeat(8_000)}'\n\nAssistant: completed step ${i + 1}\n`,
  ).join("\n");
  const maxPromptBytes = 192_000;
  assert.ok(Buffer.byteLength(bigHistory) > maxPromptBytes);

  const instructions = `<role>${"r".repeat(6_000)}</role>`;
  const { sessionId } = await fx.bridge.createSession({
    driver: "antigravity",
    cwd: fx.root,
    handoffContext: bigHistory,
    instructions,
    headless: true,
  });

  const userPrompt = "Now do the same thing for the kuku_beach skin.";
  const turnPromise = fx.bridge.startTurn({ sessionId, text: userPrompt });

  // Answer every #askAside summarization turn until the main turn is sent.
  const mainThreadId = `thread:${sessionId}`;
  let asideCount = 0;
  let turnIndex = 0;
  while (true) {
    await until("next provider turn", () => harness.runtimes.some((r) => r.active !== null));
    const rt = harness.runtimes.find((r) => r.active !== null)!;
    turnIndex += 1;
    const active = rt.active!;
    const promptBytes = Buffer.byteLength(active.input.message.text);
    assert.ok(
      promptBytes < maxPromptBytes - 8_000,
      `prompt ${turnIndex} (${promptBytes} bytes) must stay safely below Antigravity's 192 KB cap`,
    );
    if (active.input.threadId === mainThreadId) {
      assert.ok(active.input.message.text.includes("## Summary of the older turns"));
      assert.ok(active.input.message.text.includes("completed step 28"), "latest turns stay verbatim");
      assert.ok(active.input.message.text.endsWith(userPrompt), "user prompt at the tail is never truncated");
      await rt.finish("completed");
      break;
    }
    asideCount += 1;
    await rt.emit({
      type: "turn_item.updated",
      threadId: active.input.threadId,
      turnItem: {
        id: `aside-msg-${asideCount}`,
        threadId: active.input.threadId,
        type: "assistant_message",
        status: "completed",
        text: `Summary through chunk ${asideCount}.`,
      },
    });
    await rt.finish("completed");
    await until("aside session finishes", () => rt.active === null);
  }

  await turnPromise;
  assert.ok(asideCount >= 1, "older turns were summarized via aside sessions");
});

test("Cursor committed compaction without fresh usage clears stale pre-compaction context size", async (t) => {
  const harness = new FakeHarness("cursor");
  harness.canCompact = true;
  const fx = BridgeFixture.withOptions(
    {
      inspectCursorCompaction: () => ({
        kind: "committed",
        runId: "run-committed-1",
        checkpointBlobId: "bbb222",
      }),
    },
    harness,
  );
  t.after(() => fx.dispose());

  const { sessionId } = await fx.bridge.createSession({
    driver: "cursor",
    cwd: "/tmp/cursor-committed",
    headless: true,
    backgroundCompactionEnabled: true,
    autoCompactPercent: 55,
  });
  await fx.turn(harness, sessionId, "u1", { usage: usage(600_000) });
  await until("Cursor auto-compact starts", () => harness.prompts.includes("/compact"));
  // Compaction completes without reporting a shrunk token usage count.
  await harness.runtime.finish("completed", { tokenUsage: usage(600_000) });
  await until("compaction reported", () => compactions(fx) === 1);

  assert.equal(shownSize(fx), null, "stale pre-compaction token usage must be cleared");
  assert.equal(harness.threads, 1, "committed compaction keeps the same native thread");
});
