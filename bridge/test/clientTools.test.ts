// Tools and instructions that the client gives a session, against a fake harness.
import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import test, { type TestContext } from "node:test";

import * as Redacted from "effect/Redacted";

import { PendingClientCalls } from "../src/clientTools.ts";
import { nearestRuntimeMode } from "../src/bridge.ts";
import { BridgeFixture, FakeHarness, until } from "./fakeDriver.ts";

const TOOL = {
  name: "delegate",
  description: "Start an executor",
  inputSchema: { type: "object", properties: { task: { type: "string" } }, required: ["task"] },
  annotations: { readOnlyHint: true },
  _meta: { "anthropic/alwaysLoad": true },
};
const ROLE = "<eixo_team_role>\nlead\n</eixo_team_role>";

async function setup(t: TestContext, session = {}, configure: (h: FakeHarness) => void = () => {}) {
  const harness = new FakeHarness();
  configure(harness);
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true, ...session });
  return { harness, fx, bridge: fx.bridge, sessionId };
}

/** Calls the bridge's MCP server the way the harness would. */
async function mcp(harness: FakeHarness, sessionId: string, method: string, params: unknown = {}): Promise<any> {
  const config = await harness.mcpSession(sessionId);
  const res = await fetch(config.endpoint, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: config.authorizationHeader },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  return ((await res.json()) as any).result;
}

test("a client's tools reach the agent, and its answers come back", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, { clientTools: [TOOL], instructions: ROLE });
  await bridge.startTurn({ sessionId, text: "build it" });
  assert.deepEqual(harness.prompts, [`${ROLE}\n\nbuild it`]);

  const { tools } = await mcp(harness, sessionId, "tools/list");
  assert.deepEqual(tools.map((tool: any) => tool.name), ["delegate"]);
  assert.deepEqual(tools[0].annotations, TOOL.annotations);
  assert.deepEqual(tools[0]._meta, TOOL._meta);

  const call = mcp(harness, sessionId, "tools/call", { name: "delegate", arguments: { task: "x" } });
  await until("the call", () => fx.of("client_tool.call").length === 1);
  const [{ callId, name, arguments: args }] = fx.of("client_tool.call");
  assert.deepEqual([name, args], ["delegate", { task: "x" }]);
  assert.equal(bridge.answerClientTool({ sessionId, callId, text: "started" }).ok, true);
  assert.deepEqual(await call, { content: [{ type: "text", text: "started" }] });
  assert.equal(bridge.answerClientTool({ sessionId, callId, text: "again" }).ok, false);

  const second = mcp(harness, sessionId, "tools/call", { name: "delegate", arguments: {} });
  await until("the second call", () => fx.of("client_tool.call").length === 2);
  bridge.rejectClientCalls(sessionId, "gone");
  assert.deepEqual(await second, { content: [{ type: "text", text: "gone" }], isError: true });
});

test("a call nobody answers times out, and an aborted signal releases immediately", async (t) => {
  const calls = new PendingClientCalls();
  const result = await calls.call(() => {}, 5);
  assert.equal(result.isError, true);
  assert.equal(calls.size, 0);

  const ac = new AbortController();
  const pending = calls.call(() => {}, 60_000, ac.signal);
  assert.equal(calls.size, 1);
  ac.abort();
  const cancelled = await pending;
  assert.equal(cancelled.isError, true);
  assert.equal(calls.size, 0);

  // Aborting an HTTP MCP client tool call releases Bridge.hasActiveWork immediately instead of waiting 60s.
  const { harness, fx, bridge, sessionId } = await setup(t, { clientTools: [TOOL] });
  await bridge.startTurn({ sessionId, text: "work" });
  const config = await harness.mcpSession(sessionId);
  const fetchAbort = new AbortController();
  const mcpCall = fetch(config.endpoint, {
    method: "POST",
    headers: { "content-type": "application/json", authorization: config.authorizationHeader },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "delegate", arguments: {} } }),
    signal: fetchAbort.signal,
  }).catch(() => {});
  await until("client tool call emitted", () => fx.of("client_tool.call").length === 1);
  await harness.runtime.finish();
  await until("turn finished", () => fx.of("turn.completed").length === 1);
  assert.equal(bridge.hasActiveWork, true);
  fetchAbort.abort();
  await mcpCall;
  await until("hasActiveWork released after MCP abort", () => bridge.hasActiveWork === false);
});

test("tools set in the middle of a session reopen the same conversation with its new instructions", async (t) => {
  const { harness, bridge, sessionId, fx } = await setup(t);
  await fx.turn(harness, sessionId, "u1");
  const nativeId = (bridge.inspectSessionContext(sessionId) as any).nativeThreadId;
  assert.equal(await harness.mcpSession(sessionId), undefined);

  assert.equal((await bridge.setClientTools({ sessionId, clientTools: [TOOL], instructions: ROLE })).applied, true);
  assert.equal(harness.closed, 1, "the harness only reads its tools when it starts");
  await fx.turn(harness, sessionId, "u2");
  await fx.turn(harness, sessionId, "u3");
  assert.deepEqual(harness.prompts, ["u1", `${ROLE}\n\nu2`, "u3"]);
  assert.equal(harness.threads, 1);
  assert.equal((bridge.inspectSessionContext(sessionId) as any).nativeThreadId, nativeId);

  await bridge.setClientTools({ sessionId, notice: "Team mode is off." });
  await fx.turn(harness, sessionId, "u4");
  await fx.turn(harness, sessionId, "u5");
  assert.deepEqual(harness.prompts.slice(3), ["Team mode is off.\n\nu4", "u5"]);
  assert.equal(await harness.mcpSession(sessionId), undefined);
});

test("new tools wait for the running turn, and for background commands", async (t) => {
  const { harness, bridge, sessionId, fx } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  assert.equal((await bridge.setClientTools({ sessionId, clientTools: [TOOL] })).applied, false);
  assert.equal(harness.closed, 0);
  const thread = (tasks: Array<unknown>) =>
    harness.runtime.emit({
      type: "provider_thread.updated",
      threadId: `thread:${sessionId}`,
      providerThread: {
        id: "pt-1",
        appThreadId: `thread:${sessionId}`,
        nativeThreadRef: { nativeId: "native-1" },
        status: "idle",
        pendingBackgroundTasks: tasks,
      },
    });
  await thread([{ taskId: "bg-1", kind: "command", label: "dev server", awaited: false }]);
  await until("the task", () => fx.of("background_tasks.updated").at(-1)?.tasks.length === 1);
  await harness.runtime.finish();
  await until("the end", () => fx.of("turn.completed").length === 1);
  await fx.turn(harness, sessionId, "u2");
  assert.equal(harness.closed, 0, "reopening now would kill the dev server");
  await thread([]);
  await until("the task to end", () => fx.of("background_tasks.updated").at(-1)?.tasks.length === 0);
  await fx.turn(harness, sessionId, "u3");
  assert.equal(harness.closed, 1);
});

test("instructions are repeated once the harness has lost its context", async (t) => {
  const { harness, bridge, sessionId, fx } = await setup(t, { instructions: ROLE });
  await fx.turn(harness, sessionId, "u1");
  await fx.turn(harness, sessionId, "u2");
  await bridge.rewindSession({ sessionId, turns: 2 });
  await fx.turn(harness, sessionId, "u3");
  assert.deepEqual(harness.prompts, [`${ROLE}\n\nu1`, "u2", `${ROLE}\n\nu3`]);

  // Instructions that came later go away with the prompt that carried them.
  await fx.turn(harness, sessionId, "u4");
  await bridge.setClientTools({ sessionId, instructions: "<eixo_team_role>\nnew\n</eixo_team_role>" });
  await fx.turn(harness, sessionId, "u5");
  await bridge.rewindSession({ sessionId, turns: 1 });
  await fx.turn(harness, sessionId, "u6");
  await fx.turn(harness, sessionId, "u7");
  assert.deepEqual(
    harness.prompts.slice(3).map((prompt) => prompt.includes("new")),
    [false, true, true, false],
  );
});

test("a prompt the harness refused does not use up the instructions", async (t) => {
  const { harness, bridge, sessionId, fx } = await setup(t, { instructions: ROLE }, (h) => (h.failStart = true));
  await bridge.setClientTools({ sessionId, instructions: ROLE, notice: "note" });
  await assert.rejects(bridge.startTurn({ sessionId, text: "u1" }));
  harness.failStart = false;
  await fx.turn(harness, sessionId, "u1");
  assert.deepEqual(harness.prompts, [`${ROLE}\n\nnote\n\nu1`]);
});

test("a child session gets its lineage and variables, and leaves the user's skills and servers out", async (t) => {
  const { harness, bridge, sessionId, fx } = await setup(t);
  const skill = NodePath.join(process.env.HOME!, ".agents/skills/big");
  NodeFS.mkdirSync(skill, { recursive: true });
  NodeFS.writeFileSync(NodePath.join(skill, "SKILL.md"), "---\nname: big\ndescription: d\n---\n");
  const child = await bridge.createSession({
    driver: "fake",
    cwd: "/tmp",
    headless: true,
    parentSessionId: sessionId,
    inheritSkills: false,
    inheritMcp: false,
    environment: { CLAUDE_CODE_PROMPT_CACHE_TTL: "5m", "bad name": "x" },
  });
  assert.equal(child.parentSessionId, sessionId);
  assert.equal(harness.snapshots, 1, "a child starts without asking the harness again");
  await fx.turn(harness, child.sessionId, "u1");
  assert.deepEqual(Object.keys(harness.policy.environment), ["CLAUDE_CODE_PROMPT_CACHE_TTL"]);
  assert.equal(Redacted.value(harness.policy.environment.CLAUDE_CODE_PROMPT_CACHE_TTL), "5m");
  assert.ok((await harness.mcpSession(child.sessionId)).tools.disabledSkills.includes("big"));
  await fx.turn(harness, sessionId, "u1");
  assert.equal(harness.policy.environment, undefined);
  assert.equal(bridge.hasActiveWork, false, "an idle child does not hold up a reload");
});

test("a fork and a harness switch keep the client's tools", async (t) => {
  const { harness, bridge, sessionId, fx } = await setup(t, { clientTools: [TOOL], instructions: ROLE });
  await fx.turn(harness, sessionId, "u1");
  const names = (id: string) => bridge.inspectSessionContext(id).mcpAdvertisedTools.map((tool) => tool.name);
  const forked = await bridge.forkSession({ sessionId });
  assert.deepEqual(names(forked.sessionId), ["delegate"]);
  const closedBefore = fx.events.filter((e) => e.event === "session.closed").length;
  const switched = await bridge.switchHarness({ sessionId: forked.sessionId, driver: "fake" });
  assert.deepEqual(names(switched.sessionId), ["delegate"]);
  assert.equal(
    fx.events.filter((e) => e.event === "session.closed").length,
    closedBefore,
    "the id lives on, so viewers stay",
  );
  await fx.turn(harness, switched.sessionId, "u2");
  assert.match(harness.prompts.at(-1)!, /^<eixo_team_role>/);
});

test("other clients learn the text of a steer", async (t) => {
  const { harness, bridge, sessionId, fx } = await setup(t);
  await bridge.startTurn({ sessionId, text: "u1" });
  await until("the provider turn", () => harness.runtime.active !== null);
  await new Promise((r) => setTimeout(r, 20));
  await bridge.steerTurn({ sessionId, text: "use tabs", messageId: "s1" });
  await harness.runtime.emit({ type: "steer.updated", threadId: `thread:${sessionId}`, messageId: "s1", status: "completed" });
  await until("both events", () => fx.of("steer.updated").length === 2);
  assert.deepEqual(
    fx.of("steer.updated").map((e) => [e.messageId, e.status, e.text]),
    [
      ["s1", "sent", "use tabs"],
      ["s1", "completed", "use tabs"],
    ],
  );
});

test("an MCP server that we run ends with the last session of its folder", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, { cwd: "/tmp" });
  const pids = NodePath.join(fx.root, "pids");
  const script = NodePath.join(fx.root, "server.mjs");
  NodeFS.writeFileSync(
    script,
    `import fs from "node:fs";
import readline from "node:readline";
fs.appendFileSync(${JSON.stringify(pids)}, process.pid + "\\n");
readline.createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method } = JSON.parse(line);
  const result = method === "tools/list" ? { tools: [{ name: "ping", inputSchema: { type: "object" } }] } : { capabilities: {} };
  if (id !== undefined) console.log(JSON.stringify({ jsonrpc: "2.0", id, result }));
});`,
  );
  NodeFS.writeFileSync(
    NodePath.join(fx.root, "config", "mcp.json"),
    JSON.stringify({ mcpServers: { mine: { command: process.execPath, args: [script], deferred: true } } }),
  );
  const { sessionId: other } = await bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true });
  await bridge.startTurn({ sessionId, text: "u1" });
  const found = await mcp(harness, sessionId, "tools/call", { name: "tool_search", arguments: { query: "ping" } });
  assert.match(JSON.stringify(found), /mine\.ping/);
  const pid = Number(NodeFS.readFileSync(pids, "utf8"));
  const alive = () => {
    try {
      return process.kill(pid, 0);
    } catch {
      return false;
    }
  };
  await bridge.closeSession(sessionId);
  await new Promise((r) => setTimeout(r, 100));
  assert.ok(alive(), "another session of the folder may need it");
  await bridge.closeSession(other);
  await until("the end of the server", () => !alive());
});

test("a harness without the wanted mode gets one that allows no more", () => {
  assert.equal(nearestRuntimeMode("auto", ["full-access", "approval-required"]), "approval-required");
  assert.equal(nearestRuntimeMode("auto", ["full-access", "auto-accept-edits", "approval-required"]), "auto-accept-edits");
  assert.equal(nearestRuntimeMode("approval-required", ["full-access", "auto"]), "auto", "nothing weaker, so the weakest");
  assert.equal(nearestRuntimeMode("full-access", ["full-access"]), "full-access");
});

test("the probe of all harnesses does not close one that a new session waits for", async (t) => {
  const bin = NodePath.join(process.env.HOME!, "bin");
  NodeFS.mkdirSync(bin, { recursive: true });
  NodeFS.writeFileSync(NodePath.join(bin, "codex"), "#!/bin/sh\n", { mode: 0o755 });
  const path = process.env.PATH;
  process.env.PATH = `${bin}${NodePath.delimiter}${path}`;
  t.after(() => void (process.env.PATH = path));
  const harness = new FakeHarness("codex");
  harness.snapshotMs = 40;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());

  await fx.bridge.listDriversWithStatus({ cwd: "/tmp" });
  assert.equal(harness.instancesClosed, 1, "nobody needs what the probe opened");
  const probe = fx.bridge.listDriversWithStatus({ cwd: "/tmp", fresh: true });
  await new Promise((r) => setTimeout(r, 20));
  const created = fx.bridge.createSession({ driver: "codex", cwd: "/tmp", headless: true });
  await probe;
  assert.equal(harness.instancesClosed, 1);
  const { sessionId } = await created;
  await fx.turn(harness, sessionId, "u1");
});
