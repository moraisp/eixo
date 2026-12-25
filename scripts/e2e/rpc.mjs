/** The daemon: starting one of its own for the suite, talking to it, and reading its events. */
import { spawn } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeNet from "node:net";
import * as NodePath from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import * as NodeURL from "node:url";

import { startProxy } from "./proxy.mjs";

export const REPO_ROOT = NodePath.resolve(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)), "..", "..");
export const TUI_BIN = NodePath.join(REPO_ROOT, "target", "release", "eixo");
const DAEMON_ENTRY = NodePath.join(REPO_ROOT, "bridge", "src", "daemon.ts");

/** Polls until `value()` is neither false nor nullish, and returns it. */
export async function until(value, timeoutMs, what) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const got = await value();
    if (got) return got;
    if (Date.now() > deadline) throw new Error(`Timed out after ${Math.round(timeoutMs / 1000)}s waiting for ${what}`);
    await sleep(25);
  }
}

export class RpcClient {
  constructor(socketPath) {
    this.socketPath = socketPath;
    this.socket = null;
    this.closed = false;
    this.nextId = 1;
    this.pending = new Map();
    this.events = new Map();
  }

  async connect() {
    this.socket = await new Promise((resolve, reject) => {
      const s = NodeNet.createConnection(this.socketPath);
      s.once("connect", () => resolve(s));
      s.once("error", reject);
    });
    let rest = "";
    this.socket.setEncoding("utf8");
    this.socket.on("data", (chunk) => {
      const lines = (rest + chunk).split("\n");
      rest = lines.pop();
      for (const line of lines) if (line.trim()) this.#receive(JSON.parse(line));
    });
    this.socket.on("error", () => {});
    this.socket.on("close", () => {
      this.closed = true;
      for (const { reject } of this.pending.values()) reject(new Error("Daemon socket closed"));
      this.pending.clear();
    });
  }

  #receive(msg) {
    const entry = this.pending.get(msg.id);
    if (entry) {
      this.pending.delete(msg.id);
      if (msg.error) entry.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
      else entry.resolve(msg.result);
    } else if (msg.event && msg.sessionId) {
      if (!this.events.has(msg.sessionId)) this.events.set(msg.sessionId, []);
      this.events.get(msg.sessionId).push(msg);
    }
  }

  call(method, params = {}, timeoutMs = 45_000) {
    return new Promise((resolve, reject) => {
      const id = this.nextId++;
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`RPC ${method} timed out after ${timeoutMs}ms`));
      }, timeoutMs);
      const settle = (fn) => (value) => {
        clearTimeout(timer);
        fn(value);
      };
      this.pending.set(id, { resolve: settle(resolve), reject: settle(reject) });
      this.socket.write(`${JSON.stringify({ id, method, params })}\n`);
    });
  }

  /** Where the events of a session stand, for `since`. */
  mark(sessionId) {
    return this.events.get(sessionId)?.length ?? 0;
  }

  since(sessionId, mark) {
    return this.events.get(sessionId)?.slice(mark) ?? [];
  }

  /** Waits for an event after `mark` that `matches`, a name or a function, and returns it. */
  async waitFor(sessionId, mark, matches, timeoutMs) {
    const test = typeof matches === "string" ? (e) => e.event === matches : matches;
    const what = typeof matches === "string" ? matches : "an event";
    try {
      return await until(
        () => {
          if (this.closed) throw new Error("Daemon socket closed");
          return this.since(sessionId, mark).find(test);
        },
        timeoutMs,
        what,
      );
    } catch (err) {
      const seen = [...new Set(this.since(sessionId, mark).map((e) => e.event))].join(", ");
      throw new Error(`${err.message} (events: ${seen || "none"})`);
    }
  }

  close() {
    this.socket?.destroy();
  }
}

export function textOf(events) {
  const said = events.filter((e) => e.event === "assistant.completed" && e.payload?.text).map((e) => e.payload.text);
  if (said.length > 0) return said.join("\n").trim();
  return events
    .filter((e) => e.event === "assistant.delta")
    .map((e) => e.payload?.delta ?? "")
    .join("")
    .trim();
}

/** The context size in the last usage report of these events: a number, or null when it is unknown. */
export function contextOf(events) {
  return events.findLast((e) => e.event === "usage.updated" && e.payload?.tokenUsage)?.payload.tokenUsage.usedTokens;
}

export function showsCompaction(events) {
  return events.some((e) => {
    const summary = e.event === "tool.updated" ? e.payload?.summary : null;
    return summary?.actionKind === "compaction" && summary.status === "completed";
  });
}

/** Everything eixo reads or writes for itself goes to the run's own directory. */
export function isolatedEnv(dataDir, extra = {}) {
  // The suite may itself run in an eixo, or in a multiplexer that eixo would talk to.
  const outer = /^(EIXO_|T3|HC_|HERDR_|OSC7577_|TMUX)/;
  return {
    ...Object.fromEntries(Object.entries(process.env).filter(([name]) => !outer.test(name))),
    EIXO_DATA_DIR: dataDir,
    EIXO_CONFIG_DIR: NodePath.join(dataDir, "config"),
    EIXO_CACHE_DIR: NodePath.join(dataDir, "cache"),
    ...extra,
  };
}

/** What still runs, to be undone when the suite is stopped in the middle. */
export const openCleanups = new Set();

/**
 * Starts a daemon with its own directory `root`, and connects to it. Everybody has to use
 * `socketPath`, where the requests to models are counted.
 */
export async function startDaemon(root, { meterOf, keepLog, label }) {
  const socketPath = NodePath.join(root, "sock");
  const daemonPath = NodePath.join(root, "sock.daemon");
  const logPath = NodePath.join(root, "daemon.log");
  NodeFS.mkdirSync(NodePath.join(root, "config"), { recursive: true });
  const logFd = NodeFS.openSync(logPath, "w");
  const child = spawn(process.execPath, ["--max-old-space-size=512", DAEMON_ENTRY], {
    cwd: NodePath.join(REPO_ROOT, "bridge"),
    env: isolatedEnv(root, {
      // An agent that calls `eixo` gets the one that is tested here.
      PATH: `${NodePath.dirname(TUI_BIN)}${NodePath.delimiter}${process.env.PATH ?? ""}`,
      EIXO_SOCKET: daemonPath,
      EIXO_HOT_RELOAD: "0",
      EIXO_DAEMON_IDLE_MS: "300000",
    }),
    stdio: ["ignore", logFd, logFd],
  });
  NodeFS.closeSync(logFd);
  const proxy = startProxy(socketPath, daemonPath, meterOf);
  const client = new RpcClient(socketPath);
  let stopping = null;
  /** Asks the daemon to stop, so that it stops its harnesses before its files go. */
  const stop = () =>
    (stopping ??= (async () => {
      client.close();
      if (child.exitCode === null && child.signalCode === null) {
        const exited = new Promise((r) => child.once("exit", r));
        child.kill("SIGTERM");
        const forced = setTimeout(() => child.kill("SIGKILL"), 10_000);
        await exited;
        clearTimeout(forced);
      }
      proxy.close();
      if (keepLog) console.log(`\n--- Daemon log: ${label} ---\n${NodeFS.readFileSync(logPath, "utf8")}`);
      NodeFS.rmSync(root, { recursive: true, force: true });
      openCleanups.delete(stop);
    })());
  openCleanups.add(stop);
  try {
    await until(
      () => {
        if (child.exitCode !== null) throw new Error(`Daemon exited early:\n${NodeFS.readFileSync(logPath, "utf8")}`);
        return NodeFS.existsSync(daemonPath);
      },
      15_000,
      "the daemon's socket",
    );
    await client.connect();
    await client.call("daemon.info", {}, 10_000);
  } catch (err) {
    await stop();
    throw err;
  }
  return { client, socketPath, root, stop };
}
