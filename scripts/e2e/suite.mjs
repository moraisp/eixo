/** What the checks of one harness share: sessions, prompts, the results, and the pace. */
import { execFile } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { promisify } from "node:util";

import { isolatedEnv, textOf, TUI_BIN, until } from "./rpc.mjs";

export const execFileAsync = promisify(execFile);

class Skip extends Error {}
export const skip = (reason) => {
  throw new Skip(reason);
};

/** Turns that several checks look at run once, and only when one of them is selected. */
export const once = (fn) => {
  let result = null;
  return () => (result ??= fn());
};

export function expectReply(reply, pattern, what) {
  if (!pattern.test(reply)) {
    const err = new Error(`${what}: ${JSON.stringify(reply.slice(0, 200))}`);
    err.rateLimited = false;
    throw err;
  }
}

export const kindsOf = (asked) => asked.map((r) => r.kind).join(",") || "nothing";
/** The requests that are about `name`, e.g. a file. */
export const askedAbout = (asked, name) => asked.filter((r) => r.kind !== "user_input" && JSON.stringify(r).includes(name));

export const MINUTE = 60_000;
export const RATE_LIMIT_CODE = /^(?:429|rate[_ -]?limit(?:_exceeded)?|too[_ -]?many[_ -]?requests|resource[_ -]?exhausted)$/i;
export const RATE_LIMIT_MESSAGE =
  /(?:\bhttp(?:\/\d(?:\.\d)?)?\s+429\b|\bstatus(?:\s+code)?[:=\s]+429\b|\berror\s+429\b|\btoo many requests\b|\bresource[_ ]?exhausted\b|\brate[_ -]?limit(?:ed|ing|_exceeded)?\b)/i;

export function isRateLimitCode(code) {
  if (code === 429) return true;
  return typeof code === "string" && RATE_LIMIT_CODE.test(code.trim());
}

/**
 * Inspects a structured provider/transport failure payload (e.g. `turn.completed` `payload.failure`,
 * `turn.start` RPC error, or CLI `stderr`). Does not scan arbitrary model stdout or assertion text.
 */
export function isRateLimitFailure(failure) {
  if (!failure) return false;
  if (typeof failure === "string") return RATE_LIMIT_MESSAGE.test(failure);
  if (typeof failure !== "object") return false;
  if ([failure.status, failure.statusCode, failure.httpStatus].includes(429)) return true;
  if ([failure.code, failure.type, failure.reason].some(isRateLimitCode)) return true;
  if (typeof failure.message === "string" && RATE_LIMIT_MESSAGE.test(failure.message)) return true;
  if (failure.error && isRateLimitFailure(failure.error)) return true;
  return false;
}

/**
 * Returns true only for errors explicitly tagged at the provider/transport boundary (`rateLimited: true`)
 * or carrying structured HTTP 429 / provider throttle status/code fields.
 */
export function isRateLimitError(err) {
  if (!err || typeof err !== "object") return false;
  if (typeof err.rateLimited === "boolean") return err.rateLimited;
  if ([err.status, err.statusCode, err.httpStatus].includes(429)) return true;
  if ([err.code, err.type].some(isRateLimitCode)) return true;
  return false;
}

/** Keeps a harness under its limit of requests per minute. A prompt waits before it is sent, so no timeout runs. */
class Pacer {
  constructor(meter, perMinute) {
    this.meter = meter;
    this.perMinute = perMinute;
    this.expected = 0;
    this.waitedMs = 0;
    this.queue = Promise.resolve();
  }

  /** Waits for room for `requests`, the turn and the tools it will call. Returns what to call after the turn. */
  async take(requests) {
    if (!this.perMinute) return () => {};
    const turn = this.queue.then(async () => {
      const t0 = Date.now();
      const room = () => this.perMinute - this.expected - this.meter.requestsSince(Date.now() - MINUTE);
      while (room() < Math.min(requests, this.perMinute)) await sleep(250);
      this.expected += requests;
      this.waitedMs += Date.now() - t0;
    });
    this.queue = turn;
    await turn;
    return () => {
      this.expected -= requests;
    };
  }
}

export function createSuite({ harness, cfg, daemon, meter, meterOf, perMinute, opts, runPrefix = "" }) {
  const { client, socketPath, root } = daemon;
  const results = new Map();
  const lanes = [];
  const pacer = new Pacer(meter, perMinute);
  const wants = (name) => !opts.only || opts.only.has(name);

  const record = (name, status, ms, detail = "", { rateLimited = false } = {}) => {
    const isRateLimited = status === "FAIL" && Boolean(rateLimited);
    results.set(name, {
      status,
      ms,
      detail,
      rateLimited: isRateLimited,
      retries: 0,
      attempts: [{ attempt: 1, status, ms, detail, rateLimited: isRateLimited }],
    });
    const [icon, color] = { PASS: ["✔", 32], SKIP: ["○", 33], FAIL: ["✖", 31] }[status];
    const info = detail ? ` — ${detail}` : "";
    console.log(`  \x1b[${color}m${icon}\x1b[0m [${harness}] ${name.padEnd(23)} ${String(ms).padStart(6)}ms${info}`);
  };

  /** `fn` returns a line for the report, throws when the feature does not work, or calls `skip`. */
  const check = async (name, fn) => {
    if (!wants(name)) return;
    const t0 = Date.now();
    try {
      const detail = await fn();
      record(name, "PASS", Date.now() - t0, detail ?? "");
    } catch (err) {
      const skipped = err instanceof Skip;
      record(name, skipped ? "SKIP" : "FAIL", Date.now() - t0, err?.message ?? String(err), {
        rateLimited: !skipped && isRateLimitError(err),
      });
    }
  };

  /** A lane runs beside the others, when any of its checks is selected. If its setup dies, its checks fail, not the suite. */
  const lane = (checks, run) => {
    const wanted = checks.filter(wants);
    if (wanted.length === 0) return;
    const index = lanes.length + 1;
    lanes.push(async () => {
      // Keep lane workspaces outside `root` (`EIXO_DATA_DIR`) so eixo's protected-data-dir guard
      // does not treat test files as eixo's own state.
      const dir = NodePath.join(root, "..", `${harness}-work`, `${runPrefix}w${index}`);
      NodeFS.mkdirSync(dir, { recursive: true });
      const t0 = Date.now();
      let error = "its lane never got to it";
      let rateLimited = false;
      await run(dir).catch((err) => {
        error = `setup: ${err?.message ?? err}`;
        rateLimited = isRateLimitError(err);
      });
      for (const name of wanted) if (!results.has(name)) record(name, "FAIL", Date.now() - t0, error, { rateLimited });
    });
  };

  const openSession = async (cwd, extra = {}, rpc = client) => {
    const params = {
      ...{ driver: harness, cwd, model: cfg.model, effort: cfg.effort, runtimeMode: "full-access" },
      // The suite resends by itself, at a pace that helps.
      recoveryConfig: { autoResumeOnError: false, autoResumeOnUsageLimit: false },
      ...extra,
    };
    return (await rpc.call("session.create", params)).sessionId;
  };
  const closeSession = (sessionId, rpc = client) => rpc.call("session.close", { sessionId }).catch(() => {});
  /** Opens a session for `use` and closes it after. */
  const withSession = async (cwd, extra, use) => {
    const sessionId = await openSession(cwd, extra);
    try {
      return await use(sessionId);
    } finally {
      await closeSession(sessionId);
    }
  };

  /** Waits for the end of the turn that started after `mark`, and throws unless it ended as `wanted`. */
  const turnEnd = async (sessionId, mark, { rpc = client, timeoutMs = opts.timeoutMs, wanted = "completed" } = {}) => {
    const { payload } = await rpc.waitFor(sessionId, mark, "turn.completed", timeoutMs);
    const events = rpc.since(sessionId, mark);
    if (payload.status !== wanted) {
      const err = new Error(`The turn ended as ${payload.status}: ${JSON.stringify(payload.failure)}`);
      err.rateLimited = isRateLimitFailure(payload.failure);
      throw err;
    }
    return { events, reply: textOf(events), nativeThreadId: payload.nativeThreadId, mark };
  };

  /**
   * Sends one prompt and returns what came back. `decide` answers what the harness asks, and `asked`
   * has all of that. With `followUp`, it also waits until the turns that the harness adds by itself have
   * brought what that looks for. `cost` is how many requests to the model it may take, for the pace.
   * Rate-limit retries are owned by the runner according to `--retries`.
   */
  const ask = async (sessionId, text, { rpc = client, decide, followUp, extra = {}, timeoutMs, cost = 1 } = {}) => {
    const done = await pacer.take(cost);
    const mark = rpc.mark(sessionId);
    const asked = [];
    const seen = new Set();
    const answerNew = () => {
      for (const { event, payload } of decide ? rpc.since(sessionId, mark) : []) {
        const request = event === "runtime_request.updated" ? payload?.request : null;
        if (request?.status !== "pending" || seen.has(request.id)) continue;
        seen.add(request.id);
        asked.push(request);
        rpc
          .call("request.respond", { sessionId, requestId: request.id, ...decide(request) })
          .catch((err) => asked.push({ kind: "error", prompt: String(err) }));
      }
    };
    const timer = setInterval(answerNew, 50);
    try {
      // When the conversation has to be compacted first, that is a part of this call.
      try {
        await rpc.call("turn.start", { sessionId, text, ...extra }, timeoutMs ?? opts.timeoutMs);
      } catch (err) {
        if (err && typeof err === "object" && typeof err.rateLimited !== "boolean") {
          err.rateLimited = isRateLimitError(err) || isRateLimitFailure(err.message);
        }
        throw err;
      }
      const turn = await turnEnd(sessionId, mark, { rpc, timeoutMs });
      if (!followUp) return { ...turn, asked };
      const events = () => rpc.since(sessionId, mark);
      const count = (name) => events().filter((e) => e.event === name).length;
      const isOver = () => followUp(events()) && count("turn.completed") >= count("turn.started");
      await until(isOver, 60_000, "a follow-up").catch(() => {});
      return { ...turn, events: events(), reply: textOf(events()), asked };
    } finally {
      clearInterval(timer);
      done();
    }
  };

  /** Starts a prompt that runs a slow command, and returns the mark before it once `marker` shows up in a tool. */
  const startSlowCommand = async (sessionId, text, marker) => {
    const mark = client.mark(sessionId);
    await client.call("turn.start", { sessionId, text });
    const isRunning = (e) => e.event === "tool.updated" && JSON.stringify(e.payload).includes(marker);
    const first = await client.waitFor(sessionId, mark, (e) => isRunning(e) || e.event === "turn.completed", 40_000);
    if (first.event === "turn.completed") {
      throw new Error(`The turn ended before the command ran: ${JSON.stringify(textOf(client.since(sessionId, mark)).slice(0, 200))}`);
    }
    return mark;
  };

  /** Runs the Rust binary against this daemon, and returns what it printed. */
  const runCli = async (args, { cwd, env = isolatedEnv(root), socket = socketPath, timeoutMs = opts.timeoutMs, cost = 1 }) => {
    if (!NodeFS.existsSync(TUI_BIN)) skip("target/release/eixo is not built");
    const done = await pacer.take(cost);
    try {
      const all = [cfg.cliFlag, "--model", cfg.model, `--${cfg.effort}`, "--socket", socket, ...args];
      const { stdout } = await execFileAsync(TUI_BIN, all, { cwd, timeout: timeoutMs, env });
      return stdout.trim();
    } catch (err) {
      if (err && typeof err === "object" && typeof err.rateLimited !== "boolean") {
        err.rateLimited = isRateLimitError(err) || isRateLimitFailure(err.stderr);
      }
      throw err;
    } finally {
      done();
    }
  };

  const runLanes = async () => {
    const waiting = [...lanes];
    const worker = async () => {
      for (let next = waiting.shift(); next; next = waiting.shift()) await next();
    };
    await Promise.all(Array.from({ length: opts.concurrency }, worker));
  };

  return {
    ...{ harness, cfg, daemon, client, socketPath, root, meter, meterOf, perMinute, pacer, opts, results, caps: {}, altModel: cfg.model },
    ...{ wants, check, lane, openSession, closeSession, withSession, turnEnd, ask, startSlowCommand, runCli, runLanes, until },
  };
}
