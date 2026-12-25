/**
 * Sits between a daemon and everyone who talks to it (this suite, the CLI, the TUI and teams), and
 * counts what they have the models do.
 */
import * as NodeFS from "node:fs";
import * as NodeNet from "node:net";

/** Turns and tool rounds of one harness, with the time of each, for the pacer and the summary. */
export class Meter {
  constructor() {
    this.turns = 0;
    this.sessions = new Set();
    /** When each request to a model went out, as far as that shows: a turn is one, and so is every tool it calls. */
    this.requests = [];
  }

  requestsSince(since) {
    let count = 0;
    for (let i = this.requests.length - 1; i >= 0 && this.requests[i] >= since; i -= 1) count += 1;
    return count;
  }
}

/** `meterOf(driver)` says whose requests they are. Teams start sessions of other harnesses, too. */
export function startProxy(socketPath, daemonPath, meterOf) {
  const drivers = new Map();
  const seen = new Set();
  const count = (msg) => {
    if (!msg.sessionId || seen.size > 100_000) return;
    const { event, payload } = msg;
    const once = (key) => !seen.has(key) && seen.add(key);
    if (event === "turn.started" && once(`${msg.sessionId} ${payload?.runId ?? payload?.messageId}`)) {
      // The harness answers its own commands without a model.
      if (/^\/\/?\w+$/.test(payload?.text ?? "")) return;
      const meter = meterOf(drivers.get(msg.sessionId));
      meter.turns += 1;
      meter.sessions.add(msg.sessionId);
      meter.requests.push(Date.now());
    } else if (event === "tool.updated" && payload?.summary?.id && once(`${msg.sessionId} ${payload.summary.id}`)) {
      meterOf(drivers.get(msg.sessionId)).requests.push(Date.now());
    }
  };
  const eachLine = (onMessage) => {
    let rest = "";
    return (chunk) => {
      const lines = (rest + chunk).split("\n");
      rest = lines.pop();
      for (const line of lines) {
        try {
          onMessage(JSON.parse(line));
        } catch {}
      }
    };
  };

  NodeFS.rmSync(socketPath, { force: true });
  const sockets = new Set();
  const server = NodeNet.createServer((client) => {
    const daemon = NodeNet.createConnection(daemonPath);
    const asked = new Map();
    for (const [from, to] of [
      [client, daemon],
      [daemon, client],
    ]) {
      sockets.add(from);
      from.setEncoding("utf8");
      from.on("error", () => {});
      from.on("close", () => {
        sockets.delete(from);
        to.destroy();
      });
    }
    client.on(
      "data",
      eachLine(({ id, method, params }) => {
        if (method === "session.create" || method === "session.fork" || method === "session.switchHarness") {
          asked.set(id, params?.driver ?? drivers.get(params?.sessionId));
        }
      }),
    );
    daemon.on(
      "data",
      eachLine((msg) => {
        if (asked.has(msg.id)) {
          if (msg.result?.sessionId) drivers.set(msg.result.sessionId, asked.get(msg.id));
          asked.delete(msg.id);
        } else if (msg.event) count(msg);
      }),
    );
    client.pipe(daemon);
    daemon.pipe(client);
  });
  server.listen(socketPath);
  return {
    close() {
      server.close();
      for (const socket of sockets) socket.destroy();
      NodeFS.rmSync(socketPath, { force: true });
    },
  };
}
