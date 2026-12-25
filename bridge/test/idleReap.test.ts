import assert from "node:assert/strict";
import test from "node:test";

// Read once, when the bridge is loaded.
process.env.EIXO_HARNESS_IDLE_MS = "60";
const { BridgeFixture, FakeHarness, until } = await import("./fakeDriver.ts");

test("a harness opened only to fork a conversation is reaped again", async (t) => {
  const harness = new FakeHarness();
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true });
  await fx.turn(harness, sessionId, "u1");
  await until("the first reaping", () => harness.closed === 1);
  await fx.bridge.forkSession({ sessionId, closeSource: false });
  assert.equal(harness.runtimes.length, 2);
  await until("the second reaping", () => harness.closed === 2);
});

test("a harness that stopped before its first prompt has no conversation to go on with", async (t) => {
  const harness = new FakeHarness();
  harness.failResume = true;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true });
  await fx.bridge.warmSession({ sessionId });
  await until("the reaping", () => harness.closed === 1);
  const logged = t.mock.method(console, "error", () => {});
  await fx.turn(harness, sessionId, "u1");
  assert.deepEqual(harness.prompts, ["u1"]);
  assert.equal(harness.threads, 2);
  assert.equal(logged.mock.callCount(), 0, "it did not even try to resume");
});
