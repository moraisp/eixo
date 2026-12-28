import assert from "node:assert/strict";
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeNet from "node:net";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import test from "node:test";

import { callDaemon } from "../src/daemonCall.ts";

const here = NodePath.dirname(NodeURL.fileURLToPath(import.meta.url));
const daemonScript = NodePath.resolve(here, "../src/daemon.ts");

interface Frame {
  readonly id?: number;
  readonly event?: string;
  readonly result?: Record<string, unknown>;
  readonly error?: { readonly code: number; readonly message: string };
}

async function until<T>(
  what: string,
  probe: () => T | Promise<T | undefined | null | false> | undefined | null | false,
  timeoutMs = 8_000,
): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = await probe();
    if (value) return value;
    if (Date.now() >= deadline) throw new Error(`Timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 20));
  }
}

/** One NDJSON client of the daemon under test. */
class Client {
  readonly socket: NodeNet.Socket;
  readonly frames: Array<Frame> = [];
  closed = false;
  #nextId = 100;

  constructor(socket: NodeNet.Socket) {
    this.socket = socket;
    let buf = "";
    socket.setEncoding("utf8");
    socket.on("error", () => {});
    socket.once("close", () => (this.closed = true));
    socket.on("data", (chunk) => {
      buf += chunk;
      for (let nl = buf.indexOf("\n"); nl !== -1; nl = buf.indexOf("\n")) {
        const line = buf.slice(0, nl).trim();
        buf = buf.slice(nl + 1);
        if (line) this.frames.push(JSON.parse(line) as Frame);
      }
    });
  }

  static async connect(socketPath: string): Promise<Client> {
    const deadline = Date.now() + 8_000;
    for (;;) {
      const sock = NodeNet.createConnection(socketPath);
      const ok = await new Promise<boolean>((resolve) => {
        sock.once("connect", () => resolve(true));
        sock.once("error", () => resolve(false));
      });
      if (ok) return new Client(sock);
      if (Date.now() >= deadline) throw new Error(`Timed out connecting to ${socketPath}`);
      await new Promise((r) => setTimeout(r, 50));
    }
  }

  async call(method: string, params: Record<string, unknown> = {}): Promise<Frame> {
    const id = this.#nextId++;
    this.socket.write(`${JSON.stringify({ id, method, params })}\n`);
    return until(`${method} response`, () => this.frames.find((f) => f.id === id));
  }
}

/** Starts a daemon that cannot see the user's home, config, cache or data. */
async function withDaemon(
  run: (ctx: { child: NodeChildProcess.ChildProcess; socketPath: string; connect: () => Promise<Client> }) => Promise<void>,
  env: NodeJS.ProcessEnv = {},
): Promise<void> {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_daemon_"));
  const socketPath = NodePath.join(tmp, "test.sock");
  const home = NodePath.join(tmp, "home");
  NodeFS.mkdirSync(home);
  const child = NodeChildProcess.spawn(process.execPath, [daemonScript], {
    cwd: tmp,
    env: {
      ...process.env,
      HOME: home,
      XDG_CONFIG_HOME: NodePath.join(home, ".config"),
      EIXO_SOCKET: socketPath,
      EIXO_DATA_DIR: NodePath.join(tmp, "data"),
      EIXO_CONFIG_DIR: NodePath.join(tmp, "config"),
      EIXO_CACHE_DIR: NodePath.join(tmp, "cache"),
      EIXO_HOT_RELOAD: "0",
      ...env,
    },
    stdio: "ignore",
  });
  const clients: Array<Client> = [];
  try {
    await run({
      child,
      socketPath,
      connect: async () => {
        const c = await Client.connect(socketPath);
        clients.push(c);
        return c;
      },
    });
  } finally {
    for (const c of clients) c.socket.destroy();
    if (child.exitCode === null) {
      const exited = new Promise((r) => child.once("exit", r));
      child.kill("SIGKILL");
      await exited;
    }
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  }
}

test("daemon.reload announces the restart, unlinks its socket and exits cleanly", async () => {
  await withDaemon(async ({ child, socketPath, connect }) => {
    const client = await connect();
    assert.equal((await client.call("daemon.info")).result?.supportsReload, true);
    assert.equal((await client.call("session.attach", { sessionId: "missing" })).result?.attached, false);

    const reload = await client.call("daemon.reload");
    assert.equal(reload.result?.scheduled, true);
    assert.equal(reload.result?.reloadingNow, true);
    await until("daemon.restarting", () => client.frames.find((f) => f.event === "daemon.restarting"));
    await until("daemon exit", () => child.exitCode !== null);
    assert.equal(child.exitCode, 0);
    assert.equal(NodeFS.existsSync(socketPath), false, "daemon must unlink its socket on reload");
  });
});

test("malformed input from one client never takes the daemon down for the others", async () => {
  await withDaemon(async ({ child, connect }) => {
    const bad = await connect();
    const good = await connect();
    bad.socket.write('null\n[]\n42\n"x"\n{not json\n{}\n');
    await until("6 error replies", () => bad.frames.filter((f) => f.error).length >= 6);

    assert.ok((await good.call("daemon.info")).result);
    assert.ok((await bad.call("daemon.info")).result, "the offending client keeps working too");
    assert.equal(child.exitCode, null);
  });
});

test("requests that share a chunk or come in many are all read", async () => {
  await withDaemon(async ({ connect }) => {
    const client = await connect();
    const big = JSON.stringify({ id: 2, method: "session.attach", params: { sessionId: "é".repeat(1024 * 1024) } });
    client.socket.write(`{"id":1,"method":"daemon.info"}\n${big}\n\n{"id":3,"method":"daemon.info"}\n{"id":4,"method"`);
    await until("the first three", () => [1, 2, 3].every((id) => client.frames.some((f) => f.id === id && f.result)));
    assert.equal(client.frames.find((f) => f.id === 2)?.result?.sessionId, "é".repeat(1024 * 1024));
    client.socket.write(`:"daemon.info"}\n`);
    await until("the one in two parts", () => client.frames.some((f) => f.id === 4 && f.result));
    assert.deepEqual(client.frames.filter((f) => f.error), []);
  });
});

test("a line over the 16 MB limit drops that client instead of leaving its call hanging", async () => {
  await withDaemon(async ({ connect }) => {
    const bad = await connect();
    const good = await connect();
    bad.socket.write(`{"id":1,"method":"daemon.info","params":{"x":"${"y".repeat(17 * 1024 * 1024)}"}}\n`);
    await until("oversized client disconnect", () => bad.closed);
    assert.ok((await good.call("daemon.info")).result);
  });
});

test("multi-client session.close keeps a shared session alive and orphan timer reaps abandoned sessions", async () => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_daemon_ref_"));
  const socketPath = NodePath.join(tmp, "test.sock");
  const home = NodePath.join(tmp, "home");
  NodeFS.mkdirSync(home);
  const child = NodeChildProcess.spawn(process.execPath, [daemonScript], {
    cwd: tmp,
    env: {
      ...process.env,
      HOME: home,
      XDG_CONFIG_HOME: NodePath.join(home, ".config"),
      EIXO_SOCKET: socketPath,
      EIXO_DATA_DIR: NodePath.join(tmp, "data"),
      EIXO_CONFIG_DIR: NodePath.join(tmp, "config"),
      EIXO_CACHE_DIR: NodePath.join(tmp, "cache"),
      EIXO_HOT_RELOAD: "0",
      EIXO_ORPHAN_GRACE_MS: "150",
    },
    stdio: "ignore",
  });
  const clients: Array<Client> = [];
  const connect = async () => {
    const c = await Client.connect(socketPath);
    clients.push(c);
    return c;
  };
  try {
    const c1 = await connect();
    const c2 = await connect();
    const created = await c1.call("session.create", { driver: "codex", cwd: tmp, headless: true });
    const sid = String(created.result?.sessionId ?? "");
    assert.ok(sid);

    // Second pane attaches to the same session.
    const attached = await c2.call("session.attach", { sessionId: sid });
    assert.equal(attached.result?.attached, true);

    // First pane closes the session: second pane still holds it, so it remains alive.
    await c1.call("session.close", { sessionId: sid });
    const check = await c2.call("session.attach", { sessionId: sid });
    assert.equal(check.result?.attached, true);

    // Second pane disconnects abruptly: after the 150ms orphan grace period, the session is reaped.
    c2.socket.destroy();
    await until("c2 closed", () => c2.closed);
    await until("orphaned session reaped", async () => {
      const info = await c1.call("daemon.info");
      return info.result?.activeSessions === 0;
    });
    const after = await c1.call("session.attach", { sessionId: sid });
    assert.equal(after.result?.attached, false);
  } finally {
    for (const c of clients) c.socket.destroy();
    if (child.exitCode === null) {
      const exited = new Promise((r) => child.once("exit", r));
      child.kill("SIGKILL");
      await exited;
    }
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  }
});

test("a viewer gets a session's events without keeping it open, and hears when it closes", async () => {
  await withDaemon(async ({ connect }) => {
    const owner = await connect();
    const viewer = await connect();
    const created = await owner.call("session.create", { driver: "codex", cwd: "/tmp", headless: true });
    const sessionId = String(created.result?.sessionId ?? "");
    const attached = await viewer.call("session.attach", { sessionId, readOnly: true });
    assert.equal(attached.result?.attached, true);
    assert.equal((attached.result?.session as { sessionId: string }).sessionId, sessionId);

    await owner.call("mode.set", { sessionId, interactionMode: "plan" });
    const seen = (client: Client, event: string) => client.frames.some((f) => f.event === event);
    await until("the viewer to see the change", () => seen(viewer, "session.status"));

    const closed = await owner.call("session.close", { sessionId });
    assert.equal(closed.result?.closed, true, "a viewer must not hold the session open");
    await until("session.closed", () => seen(viewer, "session.closed"));
    assert.equal(seen(owner, "session.closed"), false, "the pane that closed it knows");
  });
});

test("a session whose tools were set by a client that left refuses calls instead of hanging", async () => {
  await withDaemon(async ({ connect }) => {
    const owner = await connect();
    const created = await owner.call("session.create", { driver: "codex", cwd: "/tmp", headless: true });
    const sessionId = String(created.result?.sessionId ?? "");
    const tool = { name: "delegate", description: "d", inputSchema: { type: "object" } };
    assert.equal((await owner.call("session.setClientTools", { sessionId, clientTools: [tool] })).result?.applied, true);
    const context = await owner.call("session.inspectContext", { sessionId });
    assert.deepEqual((context.result?.mcpAdvertisedTools as Array<{ name: string }>).map((t) => t.name), ["delegate"]);
    const bad = await owner.call("session.setClientTools", { sessionId, clientTools: [{ name: "no spaces" }] });
    assert.match(bad.error?.message ?? "", /name/);
    assert.equal((await owner.call("client_tool.result", { sessionId, callId: "gone", text: "x" })).result?.ok, false);

    // Forking a session that closes its source must preserve toolOwners for the forked session.
    const forked = await owner.call("session.fork", { sessionId, closeSource: true });
    const forkedSid = String(forked.result?.sessionId ?? "");
    assert.ok(forkedSid && forkedSid !== sessionId);
    const forkedCtx = await owner.call("session.inspectContext", { sessionId: forkedSid });
    assert.deepEqual((forkedCtx.result?.mcpAdvertisedTools as Array<{ name: string }>).map((t) => t.name), ["delegate"]);
  });
});

test("rules are listed and switched over the socket", async () => {
  await withDaemon(async ({ connect }) => {
    const client = await connect();
    const state = (frame: Frame) =>
      (frame.result?.rules as Array<{ id: string; state: string }>).find((r) => r.id === "agent_spawning")?.state;
    const listed = await client.call("rules.list", { driver: "claude" });
    assert.deepEqual([listed.result?.driver, listed.result?.channel, listed.result?.taken], ["claudeAgent", "system_prompt", false]);
    assert.equal(state(listed), "on");
    assert.equal(state(await client.call("rules.toggle", { id: "agent_spawning", enabled: false })), "off");
    assert.equal(state(await client.call("rules.list")), "off");
    assert.match((await client.call("rules.toggle", { id: "nobody", enabled: true })).error?.message ?? "", /no rule named/);
  });
});

test("bypass for all reaches every terminal and ends with the last one", async () => {
  await withDaemon(async ({ connect }) => {
    const first = await connect();
    const second = await connect();
    const isOn = async (client: Client) => (await client.call("permissions.set")).result?.bypassAll;
    assert.equal(await isOn(first), false);
    await first.call("permissions.set", { bypassAll: true });
    await until("the other terminal to hear of it", () =>
      second.frames.some((f) => f.event === "permissions.updated"),
    );
    first.socket.destroy();
    await until("the first to be gone", () => first.closed);
    await new Promise((r) => setTimeout(r, 100));
    assert.equal(await isOn(second), true, "the other terminal is still there");
    second.socket.destroy();
    await until("the second to be gone", () => second.closed);
    await new Promise((r) => setTimeout(r, 100));
    const third = await connect();
    assert.equal(await isOn(third), false);

    // A terminal that comes back brings it along, but does not undo what the user chose since.
    await third.call("permissions.set", { restoreBypassAll: true });
    assert.equal(await isOn(third), true);
    await third.call("permissions.set", { bypassAll: false });
    const late = await connect();
    await late.call("permissions.set", { restoreBypassAll: true });
    assert.equal(await isOn(late), false);
  });
});

test("a daemon started from an agent's shell does not pass that agent's session on to its harnesses", async (t) => {
  const bin = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_daemon_bin_"));
  t.after(() => NodeFS.rmSync(bin, { recursive: true, force: true }));
  const seen = NodePath.join(bin, "env");
  NodeFS.writeFileSync(NodePath.join(bin, "codex"), `#!/bin/sh\nenv > "${seen}.$$"\nmv "${seen}.$$" "${seen}"\nexit 1\n`, { mode: 0o755 });
  const leaked = {
    CLAUDE_CODE_TASK_LIST_ID: "outer",
    CLAUDE_CODE_MESSAGING_SOCKET: "/outer.sock",
    CLAUDE_CODE_MESSAGING_TOKEN: "outer",
    CODEX_THREAD_ID: "outer",
    T3CODE_THREAD_ID: "outer",
    EIXO_SECRET_SESSION: "outer",
  };
  const configured = { CLAUDE_CONFIG_DIR: "/mine", CLAUDE_CODE_USE_BEDROCK: "1", CLAUDE_CODE_MAX_OUTPUT_TOKENS: "9" };
  await withDaemon(
    async ({ connect }) => {
      const client = await connect();
      client.socket.write(`${JSON.stringify({ id: 1, method: "driver.probe", params: { driver: "codex", cwd: bin } })}\n`);
      await until("the harness to start", () => NodeFS.existsSync(seen));
      const env = Object.fromEntries(
        NodeFS.readFileSync(seen, "utf8").split("\n").map((line) => [line.split("=")[0], line.slice(line.indexOf("=") + 1)]),
      );
      assert.deepEqual(Object.keys(leaked).filter((name) => name in env), []);
      for (const [name, value] of Object.entries(configured)) assert.equal(env[name], value, name);
    },
    { ...leaked, ...configured, PATH: `${bin}${NodePath.delimiter}${process.env.PATH}` },
  );
});

test("daemon.info advertises supportsRollback and session.rollback is distinct from conversation-only session.rewind", async () => {
  await withDaemon(async ({ connect }) => {
    const client = await connect();
    const info = await client.call("daemon.info");
    assert.equal(info.result?.supportsRewind, true);
    assert.equal(info.result?.supportsRollback, true);
    const res = await client.call("session.rollback", { sessionId: "missing-session", turns: 1 });
    assert.match(res.error?.message ?? "", /Unknown session/);
  });
});

test("callDaemon verifies socket ownership/type, skips blank lines, catches bad JSON, and handles falsy results", async (t) => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_dcall_"));
  t.after(() => NodeFS.rmSync(dir, { recursive: true, force: true }));

  // Regular file and symlink to socket are both refused.
  const regular = NodePath.join(dir, "not-a-sock");
  NodeFS.writeFileSync(regular, "x");
  await assert.rejects(callDaemon(regular, "ping", {}), /unsafe daemon socket/);

  const sockPath = NodePath.join(dir, "srv.sock");
  let nextReply = "";
  const server = NodeNet.createServer((sock) => {
    sock.once("data", () => {
      sock.write(nextReply);
    });
  });
  await new Promise<void>((resolve) => server.listen(sockPath, resolve));
  t.after(() => server.close());

  const linkPath = NodePath.join(dir, "link.sock");
  NodeFS.symlinkSync(sockPath, linkPath);
  await assert.rejects(callDaemon(linkPath, "ping", {}), /unsafe daemon socket/);

  // Leading blank lines + falsy valid result (`false` / `0` / `null`) succeed.
  for (const val of [false, 0, "", null]) {
    nextReply = `\n  \n${JSON.stringify({ id: 1, result: val })}\n`;
    assert.equal(await callDaemon(sockPath, "test", {}), val);
  }

  // Malformed JSON rejects cleanly without throwing uncaught.
  nextReply = "{not valid json\n";
  await assert.rejects(callDaemon(sockPath, "test", {}), /Invalid JSON/);
});
