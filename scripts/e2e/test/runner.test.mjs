import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { test } from "node:test";
import * as NodeURL from "node:url";

import { executeSuiteWithRetries, HELP, parseArgs } from "../../e2e.mjs";
import { ALL_FEATURES, LANES } from "../features.mjs";
import { Meter } from "../proxy.mjs";
import { createSuite, expectReply, isRateLimitError, isRateLimitFailure, skip } from "../suite.mjs";

const E2E_SCRIPT = NodeURL.fileURLToPath(new URL("../../e2e.mjs", import.meta.url));

function makeFakeDaemon(root, onCall) {
  const events = new Map();
  const client = {
    mark: (sessionId) => events.get(sessionId)?.length ?? 0,
    since: (sessionId, mark) => events.get(sessionId)?.slice(mark) ?? [],
    waitFor: async (sessionId, mark, matches) => {
      const testFn = typeof matches === "string" ? (e) => e.event === matches : matches;
      const found = (events.get(sessionId)?.slice(mark) ?? []).find(testFn);
      if (!found) throw new Error("no matching event");
      return found;
    },
    call: async (method, params) => {
      if (onCall) return onCall(method, params, events);
      throw new Error(`unexpected RPC call: ${method}`);
    },
  };
  return { client, socketPath: NodePath.join(root, "sock"), root };
}

async function runCase({
  harness = "codex",
  cfg = { model: "gpt-6-luna", effort: "low", cliFlag: "--codex" },
  retries = 2,
  retryDelayMs = 0,
  onCall,
  checkGroups,
}) {
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_e2e_test_"));
  const sleepCalls = [];
  try {
    const daemon = makeFakeDaemon(root, onCall);
    const meter = new Meter();
    const opts = { only: null, retries, concurrency: 2, timeoutMs: 1000 };
    const suite = createSuite({ harness, cfg, daemon, meter, meterOf: () => meter, perMinute: 0, opts });
    suite.modelOf = () => cfg;
    await executeSuiteWithRetries(suite, checkGroups, {
      retryDelayMs,
      sleepImpl: async (ms) => sleepCalls.push(ms),
      log: () => {},
    });
    return { suite, sleepCalls };
  } finally {
    NodeFS.rmSync(root, { recursive: true, force: true });
  }
}

test("CLI help and parseArgs document and respect --retries", () => {
  assert.match(HELP, /--retries <n>\s+Retry rate-limited checks under the same model\/effort \(default: 2, 0 to disable\)/);
  assert.doesNotMatch(HELP, /escalating effort|low -> medium -> high/i);

  assert.equal(parseArgs([]).retries, 2);
  const zero = parseArgs(["--harness", "codex", "--retries", "0", "--only", "basic_stream"]);
  assert.equal(zero.retries, 0);
  assert.deepEqual(zero.harnesses, ["codex"]);
  assert.deepEqual([...zero.only], ["basic_stream"]);

  const helpOut = execFileSync(process.execPath, [E2E_SCRIPT, "--help"], { encoding: "utf8" });
  assert.match(helpOut, /Retry rate-limited checks under the same model\/effort/);
  assert.doesNotMatch(helpOut, /escalating effort/i);
});

test("lane inventory reports 8 turns for conversation and has unique features", () => {
  const conversation = LANES.find((lane) => lane.name === "conversation");
  assert.equal(conversation?.turns, 8);
  assert.equal(new Set(ALL_FEATURES).size, ALL_FEATURES.length);

  const listOut = execFileSync(process.execPath, [E2E_SCRIPT, "--list"], { encoding: "utf8" });
  assert.match(listOut, /conversation \(8 turns\)/);
});

test("rate-limit detection uses structured status/code or provider boundary signals and rejects incidental text", () => {
  // Positive structured provider failures
  for (const failure of [
    { status: 429, message: "slow down" },
    { statusCode: 429 },
    { code: "rate_limit_exceeded" },
    { code: "RESOURCE_EXHAUSTED" },
    { error: { status: 429, type: "rate_limit" } },
    { message: "HTTP 429 Too Many Requests" },
    "status: 429",
  ]) {
    assert.equal(isRateLimitFailure(failure), true, `expected rate limit: ${JSON.stringify(failure)}`);
  }

  // Negative provider failures (incidental numbers / generic failures)
  for (const failure of [
    { status: 500, message: "Internal Server Error" },
    { message: "expected 429 bytes, got 12" },
    { message: "took 429ms to fail" },
    "Timed out after 120s waiting for turn.completed",
  ]) {
    assert.equal(isRateLimitFailure(failure), false, `did not expect rate limit: ${JSON.stringify(failure)}`);
  }

  // Positive structured/tagged errors
  assert.equal(isRateLimitError(Object.assign(new Error("throttled"), { status: 429 })), true);
  assert.equal(isRateLimitError(Object.assign(new Error("throttled"), { code: "RESOURCE_EXHAUSTED" })), true);
  assert.equal(isRateLimitError(Object.assign(new Error("custom"), { rateLimited: true })), true);

  // Negative: arbitrary assertion messages or stdout must never trigger retries
  assert.equal(isRateLimitError(new Error("expected 429 bytes")), false);
  assert.equal(isRateLimitError(new Error("tool reply mentioned rate limit exceeded")), false);
  assert.equal(isRateLimitError(Object.assign(new Error("assertion failed"), { stdout: "HTTP 429 Too Many Requests" })), false);
  assert.equal(isRateLimitError(Object.assign(new Error("429"), { rateLimited: false })), false);
  assert.throws(
    () => expectReply("HTTP 429 Too Many Requests", /PONG/, "Expected PONG"),
    (err) => err.rateLimited === false && isRateLimitError(err) === false,
  );
});

test("non-rate-limit failures (including incidental 429 / rate-limit prose) are never retried", async () => {
  let runs = 0;
  const { suite, sleepCalls } = await runCase({
    retries: 2,
    retryDelayMs: 500,
    checkGroups: [
      (s) => {
        s.lane(["basic_stream", "todos"], async () => {
          await s.check("basic_stream", async () => {
            runs += 1;
            throw new Error("expected 429 bytes from tool output");
          });
          await s.check("todos", async () => {
            throw new Error("reply mentioned rate limit instead of DONE");
          });
        });
      },
    ],
  });

  assert.equal(runs, 1);
  assert.deepEqual(sleepCalls, []);
  for (const name of ["basic_stream", "todos"]) {
    const result = suite.results.get(name);
    assert.equal(result.status, "FAIL");
    assert.equal(result.rateLimited, false);
    assert.equal(result.retries, 0);
    assert.equal(result.attempts.length, 1);
  }
});

test("structured 429 / rate-limit failures retry under same model and effort and preserve attempt history", async () => {
  const seenConfigs = [];
  let attemptNum = 0;
  const { suite, sleepCalls } = await runCase({
    retries: 2,
    retryDelayMs: 250,
    checkGroups: [
      (s) => {
        s.lane(["basic_stream", "todos"], async () => {
          await s.check("basic_stream", async () => {
            seenConfigs.push(`${s.cfg.model}:${s.cfg.effort}`);
            attemptNum += 1;
            if (attemptNum === 1) throw Object.assign(new Error("provider throttled"), { status: 429 });
            return "ok on retry";
          });
          await s.check("todos", async () => {
            throw new Error("missing todo update");
          });
        });
      },
    ],
  });

  assert.deepEqual(seenConfigs, ["gpt-6-luna:low", "gpt-6-luna:low"]);
  assert.deepEqual(sleepCalls, [250]);

  const passed = suite.results.get("basic_stream");
  assert.equal(passed.status, "PASS");
  assert.equal(passed.rateLimited, false);
  assert.equal(passed.retries, 1);
  assert.match(passed.detail, /ok on retry.*passed after 1 rate-limit retry/);
  assert.equal(passed.attempts.length, 2);
  assert.equal(passed.attempts[0].status, "FAIL");
  assert.equal(passed.attempts[0].rateLimited, true);
  assert.equal(passed.attempts[1].status, "PASS");

  const failed = suite.results.get("todos");
  assert.equal(failed.status, "FAIL");
  assert.equal(failed.retries, 0);
  assert.equal(failed.attempts.length, 1);
});

test("--retries 0 disables retries even for structured 429 failures", async () => {
  let runs = 0;
  const { suite, sleepCalls } = await runCase({
    retries: 0,
    retryDelayMs: 250,
    checkGroups: [
      (s) => {
        s.lane(["basic_stream"], async () => {
          await s.check("basic_stream", async () => {
            runs += 1;
            throw Object.assign(new Error("HTTP 429"), { status: 429 });
          });
        });
      },
    ],
  });

  assert.equal(runs, 1);
  assert.deepEqual(sleepCalls, []);
  const result = suite.results.get("basic_stream");
  assert.equal(result.status, "FAIL");
  assert.equal(result.rateLimited, true);
  assert.equal(result.retries, 0);
  assert.equal(result.attempts.length, 1);
});

test("SKIP on a rate-limit retry cannot mask an earlier FAIL", async () => {
  let runs = 0;
  const { suite } = await runCase({
    retries: 2,
    checkGroups: [
      (s) => {
        s.lane(["basic_stream"], async () => {
          await s.check("basic_stream", async () => {
            runs += 1;
            if (runs === 1) throw Object.assign(new Error("provider throttled"), { status: 429 });
            skip("transient condition unavailable");
          });
        });
      },
    ],
  });

  assert.equal(runs, 2);
  const result = suite.results.get("basic_stream");
  assert.equal(result.status, "FAIL");
  assert.equal(result.rateLimited, false);
  assert.equal(result.retries, 1);
  assert.match(result.detail, /provider throttled.*retry 1 skipped: transient condition unavailable/);
  assert.equal(result.attempts.length, 2);
  assert.equal(result.attempts[0].status, "FAIL");
  assert.equal(result.attempts[1].status, "SKIP");
});

test("stops retrying when a rate-limit retry fails with a non-rate-limit error", async () => {
  let runs = 0;
  const { suite } = await runCase({
    retries: 3,
    checkGroups: [
      (s) => {
        s.lane(["basic_stream"], async () => {
          await s.check("basic_stream", async () => {
            runs += 1;
            if (runs === 1) throw Object.assign(new Error("throttled"), { code: "rate_limit_exceeded" });
            throw new Error("unexpected assertion mismatch");
          });
        });
      },
    ],
  });

  assert.equal(runs, 2);
  const result = suite.results.get("basic_stream");
  assert.equal(result.status, "FAIL");
  assert.equal(result.rateLimited, false);
  assert.equal(result.retries, 1);
  assert.equal(result.attempts.length, 2);
  assert.equal(result.attempts[0].rateLimited, true);
  assert.equal(result.attempts[1].rateLimited, false);
});

test("suite.ask tags structured provider 429 without a duplicated internal retry loop", async () => {
  let startCalls = 0;
  const { suite } = await runCase({
    retries: 0,
    onCall: async (method, params, events) => {
      if (method === "turn.start") {
        startCalls += 1;
        events.set(params.sessionId, [
          {
            event: "turn.completed",
            sessionId: params.sessionId,
            payload: { status: "failed", failure: { status: 429, message: "Too Many Requests" } },
          },
        ]);
        return { ok: true };
      }
      throw new Error(`unexpected method: ${method}`);
    },
    checkGroups: [
      (s) => {
        s.lane(["basic_stream"], async () => {
          await s.check("basic_stream", async () => {
            await s.ask("s1", "hello");
          });
        });
      },
    ],
  });

  assert.equal(startCalls, 1);
  const result = suite.results.get("basic_stream");
  assert.equal(result.status, "FAIL");
  assert.equal(result.rateLimited, true);
  assert.equal(result.retries, 0);
});
