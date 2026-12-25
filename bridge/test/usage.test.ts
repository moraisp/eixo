// What is left of a quota, when the harness says it and when it does not.
import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import { LastKnownLimits, serializeUsagePayload } from "../src/usage.ts";
import { BridgeFixture, FakeHarness } from "./fakeDriver.ts";

const HOUR = 60 * 60_000;
const inHours = (hours: number) => new Date(Date.now() + hours * HOUR).toISOString();
const quota = () => ({
  checkedAt: inHours(0),
  windows: [
    { id: "five_hour", kind: "session" as const, label: "Session", usedPercent: 19, resetsAt: inHours(1) },
    { id: "seven_day", kind: "weekly" as const, label: "Weekly", usedPercent: 36, resetsAt: inHours(50) },
  ],
});
const failed = { checkedAt: inHours(0), windows: [], unavailable: { reason: "probeFailed" as const } };

test("a harness that does not answer about its quota keeps the last one", async (t) => {
  const harness = new FakeHarness();
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const start = () => fx.bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true });
  assert.equal((await start()).quotaPill, null);

  harness.limits = quota();
  assert.equal((await start()).quotaPill, "5h 19% · week 36%");
  harness.limits = failed;
  const session = await start();
  assert.equal(session.quotaPill, "5h 19% · week 36%");
  assert.equal(session.usageSummary?.stale, true);
  assert.equal(session.usageSummary?.windows.length, 2);

  harness.limits = { ...failed, unavailable: { reason: "unsupported" } };
  assert.equal((await start()).quotaPill, null, "an API key has no quota");
});

test("the last known quota outlives the daemon, but not its own reset or the account", (t) => {
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-usage-test-"));
  t.after(() => NodeFS.rmSync(root, { recursive: true, force: true }));
  const file = NodePath.join(root, "cache", "usage-limits.json");
  new LastKnownLimits(file).resolve("codex", quota());

  const later = new LastKnownLimits(file);
  assert.equal(later.resolve("codex", null)?.windows.length, 2);
  assert.equal(later.resolve("claudeAgent", null), null);
  t.mock.timers.enable({ apis: ["Date"], now: Date.now() + 2 * HOUR });
  assert.deepEqual(later.resolve("codex", failed)?.windows.map((w) => w.id), ["seven_day"]);

  later.forget("codex");
  assert.equal(new LastKnownLimits(file).resolve("codex", failed), failed);
});

test("signing out forgets the quota of the account, also in open sessions", async (t) => {
  const harness = new FakeHarness("codex");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const start = () => fx.bridge.createSession({ driver: "codex", cwd: "/tmp", headless: true });
  harness.limits = quota();
  const { sessionId, quotaPill } = await start();
  assert.equal(quotaPill, "5h 19% · week 36%");

  harness.limits = undefined;
  await fx.bridge.authLogout({ driver: "codex", sessionId });
  assert.equal((await fx.bridge.attachSession(sessionId)).session?.quotaPill, null);
  assert.equal((await start()).quotaPill, null);
});

test("Cursor fresh dashboard fallback supersedes stale raw limits and reports stale: false", () => {
  const staleRaw = {
    checkedAt: inHours(-2),
    windows: [{ id: "old", kind: "session" as const, label: "Old", usedPercent: 99, resetsAt: inHours(1) }],
    stale: true,
  };
  const freshDashboard = {
    windows: [{ id: "auto", kind: "monthly" as const, label: "Auto", usedPercent: 25 }],
    spend: null,
    error: null,
    tokenSource: "cursor",
  };
  const payload = serializeUsagePayload("cursor", staleRaw, null, null, freshDashboard);
  assert.equal(payload.stale, false);
  assert.equal(payload.windows.length, 1);
  assert.equal(payload.windows[0]?.usedPercent, 25);

  const withoutDashboard = serializeUsagePayload("cursor", staleRaw, null, null, null);
  assert.equal(withoutDashboard.stale, true);
});
