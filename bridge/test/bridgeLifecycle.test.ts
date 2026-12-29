// What a session leaves behind when it is stopped, crashes or is closed at a bad moment.
import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";

import { BridgeFixture, FakeHarness, until } from "./fakeDriver.ts";

const settle = () => new Promise((r) => setTimeout(r, 40));

async function setup(t: TestContext, configure: (h: FakeHarness) => void = () => {}, session = {}) {
  const harness = new FakeHarness();
  configure(harness);
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({
    driver: "fake",
    cwd: "/tmp",
    headless: true,
    recoveryConfig: { autoResumeOnError: false },
    ...session,
  });
  return { harness, fx, bridge: fx.bridge, sessionId };
}

/** Holds the next start of the harness until `release` is called. */
function holdOpening(harness: FakeHarness) {
  const gate = Promise.withResolvers<void>();
  const started = Promise.withResolvers<void>();
  harness.openGate = gate;
  harness.openStarted = started;
  void started.promise.then(() => {
    harness.openStarted = null;
  });
  return { started: started.promise, release: gate.resolve };
}

const request = (id: string, providerTurnId: string, extra = {}) => ({
  type: "runtime_request.updated",
  runtimeRequest: { id, providerTurnId, kind: "command", status: "pending", ...extra },
});

for (const status of ["interrupted", "failed", "completed"] as const) {
  test(`a request that nobody answered goes away with its turn (${status})`, async (t) => {
    const { harness, fx, bridge, sessionId } = await setup(t);
    await bridge.startTurn({ sessionId, text: "u1" });
    await until("the provider turn", () => harness.runtime.active !== null);
    await harness.runtime.emit(request("r1", harness.runtime.active!.id));
    await until("the request", () => fx.of("runtime_request.updated").length === 1);
    await harness.runtime.finish(status);
    await until("turn.completed", () => fx.of("turn.completed").length === 1);
    assert.equal(fx.of("runtime_request.updated").at(-1).request.status, "cancelled");
    assert.equal(bridge.hasActiveWork, false);
    const { session } = await bridge.attachSession(sessionId);
    assert.deepEqual((session as any).pendingRequests, []);
  });
}

test("a request of a subagent goes away with the subagent's turn, and the others stay", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  await until("the provider turn", () => harness.runtime.active !== null);
  await harness.runtime.emit(request("child", "child-turn"));
  await harness.runtime.emit(request("root", harness.runtime.active!.id));
  await until("the requests", () => fx.of("runtime_request.updated").length === 2);
  await harness.runtime.emit({
    type: "provider_turn.updated",
    providerTurn: { id: "child-turn", providerThreadId: "pt-child", status: "interrupted" },
  });
  await settle();
  const { session } = await bridge.attachSession(sessionId);
  assert.deepEqual((session as any).pendingRequests.map((r: any) => r.id), ["root"]);
});

test("a question that a message answers does not outlive a stopped turn", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  await until("the provider turn", () => harness.runtime.active !== null);
  await harness.runtime.emit(
    request("q", harness.runtime.active!.id, { kind: "user_input", responseCapability: { type: "message" } }),
  );
  await settle();
  await harness.runtime.finish("interrupted");
  await until("turn.completed", () => fx.of("turn.completed").length === 1);
  assert.equal(bridge.hasActiveWork, false);
});

test("a request that waits between turns goes away with the harness", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await fx.turn(harness, sessionId, "u1");
  await harness.runtime.emit(request("late", "background-turn"));
  await until("the request", () => fx.of("runtime_request.updated").length === 1);
  await harness.runtime.crash("exited");
  await until("session.error", () => fx.of("session.error").length === 1);
  assert.equal(fx.of("runtime_request.updated").at(-1).request.status, "cancelled");
  assert.equal(bridge.hasActiveWork, false);
});

test("a password prompt that is open between turns is declined when the harness is lost", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, { headless: false, userPresent: true });
  await fx.turn(harness, sessionId, "u1");
  const gone = new AbortController();
  t.after(() => gone.abort());
  const answer = bridge.askpass({ pid: process.pid, session: sessionId, prompt: "Password:" }, gone.signal);
  const cards = () => fx.of("runtime_request.updated").map((p) => (p.request as { status: string }).status);
  await until("the prompt", () => cards().length === 1);
  await harness.runtime.crash("exited");
  assert.deepEqual(await Promise.race([answer, settle().then(() => "still waiting")]), { declined: true });
  assert.deepEqual(cards(), ["pending", "cancelled"]);
});

test("a prompt after a force stop does not leave the harness that was opening behind", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  const opening = holdOpening(harness);
  const stopped = bridge.startTurn({ sessionId, text: "stopped" });
  await opening.started;
  await bridge.interruptTurn({ sessionId, force: true });
  harness.openGate = null;
  await bridge.startTurn({ sessionId, text: "next" });
  const current = harness.runtime;
  opening.release();
  assert.equal((await stopped).interrupted, true);
  await until("the late harness", () => harness.runtimes.length === 2);
  await until("the late harness to close", () => harness.closed === 1);
  assert.deepEqual(harness.prompts, ["next"]);
  await current.finish();
  await until("the end of the turn", () => fx.of("turn.completed").at(-1).status === "completed");
  await bridge.closeSession(sessionId);
  assert.equal(harness.closed, 2);
});

test("a session closed while it waits for a shared process does not keep that process", async (t) => {
  const harness = new FakeHarness("codex");
  harness.shared = true;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const create = async () => (await fx.bridge.createSession({ driver: "codex", cwd: "/tmp", headless: true })).sessionId;
  const [first, second] = [await create(), await create()];
  const opening = holdOpening(harness);
  const one = fx.bridge.startTurn({ sessionId: first, text: "one" });
  await opening.started;
  const two = fx.bridge.startTurn({ sessionId: second, text: "two" });
  await settle();
  await fx.bridge.closeSession(second);
  opening.release();
  assert.equal((await two).interrupted, true);
  await one;
  assert.deepEqual(harness.prompts, ["one"]);
  const closing = fx.bridge.closeSession(first);
  await until("it to leave", () => harness.unloads.length > 0);
  for (const unload of harness.unloads) unload();
  await closing;
  assert.equal(harness.closed, 1);
});

/** A session whose harness is opening again, only to compact in the background. */
async function compactingWhileOpening(t: TestContext) {
  const s = await setup(t, (h) => (h.canCompact = true));
  await s.fx.turn(s.harness, s.sessionId, "u1");
  await s.bridge.interruptTurn({ sessionId: s.sessionId, force: true });
  const opening = holdOpening(s.harness);
  const compaction = s.bridge.compactSession({ sessionId: s.sessionId, backgroundAuto: true });
  await opening.started;
  return { ...s, opening, compaction };
}

const inTime = <T>(what: string, work: Promise<T>): Promise<T> =>
  Promise.race([work, new Promise<never>((_, reject) => setTimeout(() => reject(new Error(`${what} hangs`)), 1_000).unref())]);

test("a prompt waits for a background compaction whose harness is still opening", async (t) => {
  const { harness, bridge, sessionId, opening, compaction } = await compactingWhileOpening(t);
  const prompt = bridge.startTurn({ sessionId, text: "u2" });
  prompt.catch(() => {});
  await settle();
  opening.release();
  await compaction;
  await until("the compaction", () => harness.prompts.at(-1) === "/compact");
  await harness.runtime.finish();
  await inTime("the prompt", prompt);
  assert.equal(harness.prompts.at(-1), "u2");
});

test("stopping a background compaction whose harness is still opening leaves the session usable", async (t) => {
  const { harness, bridge, sessionId, opening, compaction } = await compactingWhileOpening(t);
  await bridge.interruptTurn({ sessionId });
  opening.release();
  await compaction;
  await inTime("the next prompt", bridge.startTurn({ sessionId, text: "u2" }));
  assert.deepEqual(harness.prompts, ["u1", "u2"]);
});

test("closing a session answers a prompt that waits for a compaction", async (t) => {
  const { bridge, sessionId, opening, compaction } = await compactingWhileOpening(t);
  const prompt = bridge.startTurn({ sessionId, text: "u2" });
  prompt.catch(() => {});
  await settle();
  const closing = bridge.closeSession(sessionId);
  try {
    assert.equal((await inTime("the prompt", prompt)).interrupted, true);
  } finally {
    opening.release();
    await closing;
    await compaction.catch(() => {});
  }
});

test("a planned retry counts as work, so a reload does not drop it", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, () => {}, { recoveryConfig: undefined });
  await bridge.startTurn({ sessionId, text: "u1" });
  await harness.runtime.crash("socket hang up");
  await until("the plan", () => fx.of("turn.recovery_scheduled").length === 1);
  assert.equal(bridge.hasActiveWork, true);
  bridge.cancelRecovery({ sessionId });
  assert.equal(bridge.hasActiveWork, false);
});

test("an event that breaks its handler does not end the harness", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  await until("the turn", () => harness.runtime.active !== null);
  const { id, input } = harness.runtime.active!;
  // Thrown while the effect runs, not while it is made.
  const event = { type: "turn.terminal", providerThreadId: input.providerThread.id, providerTurnId: id, status: "failed" };
  Object.defineProperty(event, "failure", { get: () => { throw new Error("broken event"); } });
  await harness.runtime.emit(event);
  await settle();
  assert.deepEqual(fx.of("session.error"), []);
  assert.equal(harness.closed, 0);
});

test("an Antigravity turn ending on the standalone network banner fails and schedules recovery", async (t) => {
  const harness = new FakeHarness("antigravity");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({
    driver: "antigravity",
    cwd: "/tmp",
    headless: true,
    recoveryConfig: { autoResumeOnError: true, autoResumeMaxRetries: 5, retryBaseDelayMs: 5_000 },
  });
  await fx.bridge.startTurn({ sessionId, text: "u1" });
  await until("the turn", () => harness.runtime.active !== null);
  const { id, input } = harness.runtime.active!;
  await harness.runtime.emit({
    type: "turn_item.updated",
    turnItem: {
      id: "msg-1",
      threadId: input.threadId,
      type: "assistant_message",
      status: "completed",
      text: "\n⚠ There was a network issue connecting to the server, please try again.\n",
    },
  });
  await harness.runtime.finish("completed");
  await until("turn.completed", () => fx.of("turn.completed").length === 1);
  assert.equal(fx.of("turn.completed").at(-1).status, "failed");
  assert.equal(fx.of("turn.completed").at(-1).failure?.class, "transport_error");
  await until("recovery scheduled", () => fx.of("turn.recovery_scheduled").length === 1);
  assert.equal(fx.of("turn.recovery_scheduled").at(-1).kind, "transient_network");
  assert.equal(fx.of("turn.recovery_scheduled").at(-1).maxAttempts, 5);
  fx.bridge.cancelRecovery({ sessionId });
});

test("an Antigravity reply that only quotes the network banner stays completed", async (t) => {
  const harness = new FakeHarness("antigravity");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({
    driver: "antigravity",
    cwd: "/tmp",
    headless: true,
    recoveryConfig: { autoResumeOnError: true, autoResumeMaxRetries: 5, retryBaseDelayMs: 5_000 },
  });
  await fx.bridge.startTurn({ sessionId, text: "u1" });
  await until("the turn", () => harness.runtime.active !== null);
  const { input } = harness.runtime.active!;
  await harness.runtime.emit({
    type: "turn_item.updated",
    turnItem: {
      id: "msg-1",
      threadId: input.threadId,
      type: "assistant_message",
      status: "completed",
      text: "The log showed `⚠ There was a network issue connecting to the server, please try again.` six times.",
    },
  });
  await harness.runtime.finish("completed");
  await until("turn.completed", () => fx.of("turn.completed").length === 1);
  assert.equal(fx.of("turn.completed").at(-1).status, "completed");
  assert.equal(fx.of("turn.recovery_scheduled").length, 0);
});
