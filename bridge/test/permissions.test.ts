// What the bridge does with the requests of a harness in each permission mode, and with its own.
import assert from "node:assert/strict";
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test, { type TestContext } from "node:test";

import { DEFAULT_MAX_TURNS_RETAINED, SessionFileRollbackStore } from "../src/fileRollback.ts";
import { BridgeFixture, FakeHarness, until } from "./fakeDriver.ts";

const settle = () => new Promise((r) => setTimeout(r, 40));
const SECRET = "correct horse 7";

async function setup(t: TestContext, { driver = "fake", runtimeMode = "approval-required", ...session }: Record<string, any> = {}) {
  const harness = new FakeHarness(driver);
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({ driver, cwd: fx.root, runtimeMode, mediaEnabled: false, ...session });
  await fx.bridge.startTurn({ sessionId, text: "u1" });
  await until("the provider turn", () => harness.runtime.active !== null);
  await settle();
  /** The harness asks for something, with the details in a second event as upstream sends them. */
  const ask = async (id: string, kind = "command", detail: Record<string, unknown> = {}) => {
    const { threadId } = harness.runtime.active!.input;
    const runtimeRequest = { id, providerTurnId: harness.runtime.active!.id, kind, status: "pending" };
    await harness.runtime.emit({ type: "runtime_request.updated", runtimeRequest });
    await harness.runtime.emit({
      type: "turn_item.updated",
      turnItem: { id: `item-${id}`, threadId, type: "approval_request", status: "waiting", requestId: id, requestKind: kind, prompt: "do it", ...detail },
    });
    await settle();
  };
  const shown = (id?: string) =>
    fx.of("runtime_request.updated").map((p) => p.request).filter((r) => r.status === "pending" && (!id || r.id === id));
  const answers = () => harness.responses.map((r) => `${r.requestId}:${r.decision}`);
  return { harness, fx, bridge: fx.bridge, sessionId, ask, shown, answers };
}

/** Calls a tool of the bridge's MCP server the way a harness does. */
async function callTool(harness: FakeHarness, sessionId: string, name: string, args: Record<string, unknown>, signal?: AbortSignal) {
  const mcp = await harness.mcpSession(sessionId);
  const response = await fetch(mcp.endpoint, {
    method: "POST",
    headers: { "Content-Type": "application/json", Authorization: mcp.authorizationHeader },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: name === "" ? "tools/list" : "tools/call", params: { name, arguments: args } }),
    ...(signal ? { signal } : {}),
  });
  return ((await response.json()) as any).result;
}

test("a request reaches the screen once, with its details", async (t) => {
  const { ask, shown, answers } = await setup(t);
  await ask("r1", "command", { prompt: "touch a", reason: "because" });
  assert.equal(shown().length, 1);
  assert.deepEqual([shown()[0].prompt, shown()[0].reason], ["touch a", "because"]);
  assert.deepEqual(answers(), []);
});

test("Plan refuses edits unseen and still asks about commands", async (t) => {
  const { ask, shown, answers } = await setup(t, { runtimeMode: "full-access", interactionMode: "plan" });
  await ask("r1", "file-change");
  await ask("r2", "command");
  assert.deepEqual(answers(), ["r1:decline"]);
  assert.deepEqual(shown().map((r) => r.id), ["r2"]);
});

test("in Bypass only a harness's own safety check asks, and it says so", async (t) => {
  const { ask, shown, answers, bridge } = await setup(t, { runtimeMode: "full-access" });
  await ask("r1", "command", { reason: "Removal safety check: rm on /" });
  assert.equal(shown("r1")[0].fullAccessOverride, "provider_check");
  await bridge.setPermissions({ safetyPrompts: "deny" });
  await ask("r2", "command", { fullAccessOverride: "ask_rule" });
  assert.deepEqual(shown("r2"), []);
  assert.deepEqual(answers(), ["r2:decline"]);
});

test("Bypass for all lets waiting requests go, but not questions and safety checks", async (t) => {
  const { ask, shown, answers, bridge, fx, harness, sessionId } = await setup(t);
  await ask("r1");
  await ask("r2", "command", { fullAccessOverride: "provider_check" });
  await ask("q1", "user_input");
  await bridge.setPermissions({ bypassAll: true });
  await settle();
  assert.deepEqual(answers(), ["r1:accept"]);
  assert.deepEqual(fx.of("permissions.updated"), [{ bypassAll: true }]);
  assert.equal(fx.of("session.status").at(-1).bypassAll, true);
  assert.equal(fx.of("runtime_request.updated").at(-1).request.status, "resolved");
  // The turn began in Ask, so its harness goes on asking. We answer for the user.
  await ask("r3", "file-change");
  assert.deepEqual(answers(), ["r1:accept", "r3:accept"]);
  assert.equal(shown("r3").length, 0);

  await harness.runtime.finish();
  await until("the turn to end", () => fx.of("turn.completed").length === 1);
  await fx.turn(harness, sessionId, "u2");
  assert.deepEqual(harness.modeNotes, ["Ask", "Bypass"]);
  await fx.turn(harness, sessionId, "u3");
  assert.equal(harness.modeNotes.at(-1), null, "said once");
});

test("a stricter mode waits for the next turn and says so", async (t) => {
  const { bridge, sessionId, harness, fx } = await setup(t, { runtimeMode: "full-access" });
  const changed = await bridge.setMode({ sessionId, runtimeMode: "approval-required" });
  assert.equal((changed as any).modeNextTurn, true);
  const plan = await bridge.setMode({ sessionId, interactionMode: "plan" });
  assert.deepEqual([plan.ok, (plan as any).runtimeMode], [true, "approval-required"]);
  await harness.runtime.finish();
  await until("the turn to end", () => fx.of("turn.completed").length === 1);
  await fx.turn(harness, sessionId, "u2");
  assert.equal(harness.modeNotes.at(-1), "Plan");
});

test("a headless prompt goes out as it is, except in plan mode", async (t) => {
  for (const [mode, notes] of [
    [{ runtimeMode: "full-access" }, [null]],
    [{ interactionMode: "plan" }, ["Plan"]],
  ] as const) {
    const { harness } = await setup(t, { ...mode, headless: true });
    assert.deepEqual(harness.modeNotes, notes);
  }
});

test("agy's 'for this session' is kept by us and ends with the mode", async (t) => {
  const { ask, shown, answers, bridge, sessionId } = await setup(t, { driver: "antigravity" });
  const options = [{ decision: "accept", label: "Allow once" }, { decision: "decline", label: "Deny" }];
  await ask("r1", "command", { options });
  assert.deepEqual(shown("r1")[0].options.map((o: any) => o.decision), ["accept", "acceptForSession", "decline"]);
  await bridge.respondToRequest({ sessionId, requestId: "r1", decision: "acceptForSession" });
  await ask("r2");
  await ask("r3", "file-change");
  assert.deepEqual(answers(), ["r1:accept", "r2:accept"]);
  assert.deepEqual(shown().map((r) => r.id), ["r1", "r3"]);
  await bridge.setMode({ sessionId, runtimeMode: "auto-accept-edits" });
  await ask("r4");
  assert.equal(shown("r4").length, 1);
});

test("Codex's 'for this session' covers its subagents, says what it covers, and not the next safety check", async (t) => {
  const { ask, shown, answers, bridge, sessionId } = await setup(t, { driver: "codex" });
  await ask("r1", "command", { prompt: "touch a" });
  assert.deepEqual(shown("r1")[0].options.map((o: any) => o.label), ["Allow", "Allow all commands this session", "Deny"]);
  await bridge.respondToRequest({ sessionId, requestId: "r1", decision: "acceptForSession" });
  // Codex would keep it for one thread, and a subagent is another one.
  await ask("r2", "command", { prompt: "touch b" });
  await ask("r3", "file-change");
  assert.deepEqual(answers(), ["r1:accept", "r2:accept"]);
  await ask("r4", "command", { fullAccessOverride: "provider_check" });
  assert.deepEqual(shown("r4")[0].options.map((o: any) => o.decision), ["accept", "decline"]);
  assert.deepEqual(shown().map((r) => r.id), ["r1", "r3", "r4"]);
});

test("Claude's 'for this session' outlives its process, for the same command only", async (t) => {
  const { ask, shown, answers, bridge, sessionId } = await setup(t, { driver: "claudeAgent" });
  await ask("r1", "command", { prompt: "touch a" });
  assert.equal(shown("r1")[0].options, undefined, "Claude's own words stay");
  await bridge.respondToRequest({ sessionId, requestId: "r1", decision: "acceptForSession" });
  await ask("e1", "file-change", { prompt: "Edit a" });
  await bridge.respondToRequest({ sessionId, requestId: "e1", decision: "acceptForSession" });
  // Its process was closed in the meantime, so it asks again.
  await ask("r2", "command", { prompt: "touch a" });
  await ask("r3", "command", { prompt: "touch a; touch b" });
  await ask("r4", "command", { prompt: "touch a", reason: "Outside of the sandbox" });
  await ask("r5", "command", { prompt: "touch a", fullAccessOverride: "provider_check" });
  await ask("e2", "file-change", { prompt: "Edit a" });
  assert.deepEqual(answers(), ["r1:acceptForSession", "e1:acceptForSession", "r2:accept"]);
  assert.deepEqual(shown().map((r) => r.id), ["r1", "e1", "r3", "r4", "r5", "e2"]);
  await bridge.setMode({ sessionId, runtimeMode: "auto-accept-edits" });
  await ask("r6", "command", { prompt: "touch a" });
  assert.equal(shown("r6").length, 1);
});

test("Cursor's hook asks us, and closing it takes the card away", async (t) => {
  const { harness, fx, bridge, sessionId, shown } = await setup(t, { driver: "cursor" });
  const call = (tool_name: string, tool_input: object, conversation_id = "native-1", signal?: AbortSignal) =>
    bridge.checkToolCall({ harness: "cursor", event: { conversation_id, tool_name, tool_input } }, signal);
  assert.equal((await call("Shell", { command: "touch a" }, "someone-else")).verdict, "deny");
  assert.equal((await call("Read", { file_path: "a" })).verdict, "allow");

  const allowed = call("Shell", { command: "touch a" });
  await until("the card", () => shown().length === 1);
  assert.equal(shown()[0].prompt, "touch a");
  await bridge.respondToRequest({ sessionId, requestId: shown()[0].id, decision: "acceptForSession" });
  assert.equal((await allowed).verdict, "allow");
  assert.equal((await call("Shell", { command: "touch b" })).verdict, "allow");

  const refused = call("Write", { file_path: "a", content: "x" });
  await until("the second card", () => shown().length === 2);
  await bridge.respondToRequest({ sessionId, requestId: shown()[1].id, decision: "decline", feedback: "not there" });
  assert.deepEqual(await refused, { verdict: "deny", message: "The user declined this and said: not there" });

  const gone = new AbortController();
  const dropped = call("Delete", { path: "a" }, "native-1", gone.signal);
  await until("the third card", () => shown().length === 3);
  assert.equal(bridge.hasActiveWork, true);
  gone.abort();
  assert.equal((await dropped).verdict, "deny");
  assert.deepEqual(fx.of("runtime_request.updated").at(-1).request.status, "cancelled");

  await bridge.setMode({ sessionId, interactionMode: "plan" });
  assert.match((await call("Write", { file_path: "a" })).message!, /read-only/);
  assert.equal(harness.responses.length, 0);
});

for (const driver of ["cursor", "pi"] as const) {
  test(`ask_user puts ${driver}'s questions to the user`, async (t) => {
    const { harness, bridge, sessionId, shown } = await setup(t, { driver });
    const tools = (await callTool(harness, sessionId, "", {})).tools.map((tool: any) => tool.name);
    assert.deepEqual(tools, ["run_with_secret", "ask_user"]);
    const answer = callTool(harness, sessionId, "ask_user", { questions: [{ question: "Which color?", options: ["Red", "Blue"] }] });
    await until("the question", () => shown().length === 1);
    const { id, questions } = shown()[0];
    assert.equal(questions[0].allowCustomAnswer, true);
    await bridge.respondToRequest({ sessionId, requestId: id, answers: { q1: "Teal" } });
    assert.equal((await answer).content[0].text, "Which color?\n→ Teal");
  });
}

test("Cursor's hook waits for the user in place of our tools, which Cursor would give up on", async (t) => {
  const { harness, fx, bridge, sessionId, shown } = await setup(t, { driver: "cursor" });
  const args = { argv: ["wc", "-c"], delivery: "stdin", reason: "r", label: "key" };
  const hook = bridge.checkToolCall({
    harness: "cursor",
    event: {
      hook_event_name: "beforeMCPExecution",
      conversation_id: "native-1",
      mcp_server_name: "t3-code",
      tool_name: "run_with_secret",
      tool_input: JSON.stringify(args),
    },
  });
  await until("the card", () => shown().length === 1);
  await bridge.respondToRequest({ sessionId, requestId: shown()[0].id, decision: "accept", secret: "abc" });
  assert.equal((await hook).verdict, "allow");
  const reordered = { label: "key", reason: "r", delivery: "stdin", argv: ["wc", "-c"] };
  assert.match((await callTool(harness, sessionId, "run_with_secret", reordered)).content[0].text, /^4\n/);
  assert.equal(shown().length, 1);
  // The answer counted for one call.
  const gone = new AbortController();
  const next = callTool(harness, sessionId, "run_with_secret", args, gone.signal).catch(() => "gone");
  await until("a new card", () => shown().length === 2);
  gone.abort();
  assert.equal(await next, "gone");
  await until("the card to go", () => fx.of("runtime_request.updated").at(-1).request.status === "cancelled");
});

test("a secret goes to its command and nowhere else", async (t) => {
  const { harness, fx, bridge, sessionId, shown } = await setup(t);
  const logged: Array<unknown> = [];
  for (const method of ["log", "error", "warn"] as const) {
    t.mock.method(console, method, (...args: Array<unknown>) => void logged.push(...args.map(String)));
  }
  const args = { argv: ["sh", "-c", 'read -r s; printf %s "$s" | wc -c; echo "$s"; printf %s "$s" | base64'], delivery: "stdin", reason: "To test", label: "npm token" };
  const answer = callTool(harness, sessionId, "run_with_secret", args);
  await until("the card", () => shown().length === 1);
  const card = shown()[0];
  assert.deepEqual([card.kind, card.prompt, card.reason], ["secret", "npm token", "To test"]);
  assert.deepEqual(card.secret.argv, args.argv);
  await bridge.respondToRequest({ sessionId, requestId: card.id, decision: "accept", secret: SECRET });
  const result = await answer;
  assert.match(result.content[0].text, new RegExp(`^${SECRET.length}\n\\[secret\\]\n\\S*\\[secret\\]\\S*\n\\[exit code 0\\]$`));

  // Nothing that is kept or sent has it, in any form.
  const seen = JSON.stringify([fx.events, logged, harness.prompts, harness.responses, result, (await bridge.attachSession(sessionId)) as any]);
  const files = (NodeFS.readdirSync(fx.root, { recursive: true, withFileTypes: true }) as Array<NodeFS.Dirent>)
    .filter((entry) => entry.isFile())
    .map((entry) => NodeFS.readFileSync(NodePath.join(entry.parentPath, entry.name), "utf8"));
  for (const form of [SECRET, encodeURIComponent(SECRET), Buffer.from(SECRET).toString("base64").slice(0, -2)]) {
    assert.ok(!seen.includes(form));
    assert.ok(!files.some((file) => file.includes(form)));
  }
});

test("no secret is asked for in Plan, without a user, or after a no", async (t) => {
  const { harness, bridge, sessionId, shown } = await setup(t, { runtimeMode: "full-access" });
  const args = { argv: ["touch", "ran"], delivery: "stdin", reason: "r" };
  const answer = callTool(harness, sessionId, "run_with_secret", args);
  await until("the card, even in Bypass", () => shown().length === 1);
  await bridge.setPermissions({ bypassAll: true });
  await bridge.respondToRequest({ sessionId, requestId: shown()[0].id, decision: "decline", feedback: "use the other key" });
  const refused = await answer;
  assert.equal(refused.isError, true);
  assert.match(refused.content[0].text, /declined and said: use the other key/);
  await bridge.setMode({ sessionId, interactionMode: "plan" });
  assert.match((await callTool(harness, sessionId, "run_with_secret", args)).content[0].text, /read-only/);
  assert.equal(shown().length, 1);
  assert.ok(!NodeFS.existsSync(NodePath.join(bridge.inspectSessionContext(sessionId) ? harness.policy.cwd : "", "ran")));

  const { sessionId: alone } = await bridge.createSession({ driver: "fake", cwd: "/tmp", headless: true });
  await bridge.startTurn({ sessionId: alone, text: "u1" });
  assert.equal(await harness.mcpSession(alone), undefined);
  assert.equal(harness.policy.environment, undefined);
});

test("askpass finds its session, tells sudo from others, and notices a second try", async (t) => {
  const { fx, bridge, sessionId, shown, harness } = await setup(t);
  const { SUDO_ASKPASS, EIXO_SECRET_SESSION } = harness.policy.environment;
  assert.ok(SUDO_ASKPASS && EIXO_SECRET_SESSION);
  const signal = new AbortController().signal;
  await assert.rejects(bridge.askpass({ session: "gone", pid: process.pid, prompt: "Password:" }, signal), /No open session/);
  for (const again of [false, true]) {
    const answer = bridge.askpass({ session: sessionId, pid: process.pid, prompt: "[sudo] password for me:" }, signal);
    await until("the card", () => shown().length === (again ? 2 : 1));
    const { secret, id } = shown().at(-1);
    assert.equal(secret.from, "program", "a program that only says it is sudo");
    assert.match(secret.warnings[0], /not sudo/);
    assert.equal(secret.again, again);
    await bridge.respondToRequest({ sessionId, requestId: id, decision: "accept", secret: SECRET });
    assert.deepEqual(await answer, { secret: SECRET });
  }
  assert.ok(!JSON.stringify(fx.events).includes(SECRET));
  assert.deepEqual(await bridge.askpass({ ticket: "made-up", pid: 1 }, signal), { declined: true });
});

test("the user's own dialog comes before our card", async (t) => {
  const { harness, fx, bridge, sessionId, shown } = await setup(t);
  const request = NodePath.join(fx.root, "request.json");
  await bridge.setPermissions({ secretHook: `cat > '${request}'; echo from-hook` });
  const args = { argv: ["wc", "-c"], delivery: "stdin", reason: "r", label: "key" };
  assert.match((await callTool(harness, sessionId, "run_with_secret", args)).content[0].text, /^10\n/);
  const told = JSON.parse(NodeFS.readFileSync(request, "utf8"));
  assert.deepEqual([told.prompt, told.argv, told.harness], ["key", args.argv, "fake"]);
  await bridge.setPermissions({ secretHook: "exit 1" });
  assert.match((await callTool(harness, sessionId, "run_with_secret", args)).content[0].text, /declined/);
  assert.equal(shown().length, 0);
  await bridge.setPermissions({ secretHook: "exit 7" });
  const answer = callTool(harness, sessionId, "run_with_secret", args);
  await until("our card", () => shown().length === 1);
  await bridge.respondToRequest({ sessionId, requestId: shown()[0].id, decision: "cancel" });
  assert.match((await answer).content[0].text, /declined/);
});

test("Antigravity edit_file and replace_file_content do not treat Target/TargetContent code as file paths", async (t) => {
  const { fx, bridge } = await setup(t, { driver: "antigravity", runtimeMode: "auto-accept-edits" });
  const artifactDir = NodePath.join(fx.root, "artifacts");
  NodeFS.mkdirSync(artifactDir, { recursive: true });
  const insideProject = NodePath.join(fx.root, "src", "main.ts");
  NodeFS.mkdirSync(NodePath.dirname(insideProject), { recursive: true });

  const editRes = await bridge.checkToolCall({
    harness: "antigravity",
    event: {
      conversationId: "native-1",
      toolCall: {
        name: "edit_file",
        args: {
          Path: insideProject,
          Target: "const secret = '/etc/passwd';",
          Replacement: "const secret = 'ok';",
        },
      },
    },
  });
  assert.equal(editRes.verdict, "allow");

  const planRes = await bridge.checkToolCall({
    harness: "antigravity",
    event: {
      conversationId: "native-1",
      artifactDirectoryPath: artifactDir,
      toolCall: {
        name: "replace_file_content",
        args: {
          TargetFile: NodePath.join(artifactDir, "plan.md"),
          TargetContent: "touch /etc/hosts && edit ~/something",
          ReplacementContent: "done",
        },
      },
    },
  });
  assert.equal(planRes.verdict, "allow");
});

test("Antigravity reads small copies of large media, but never of a file it has to ask about", async (t) => {
  const { fx, bridge, sessionId } = await setup(t, { driver: "antigravity", runtimeMode: "approval-required" });
  const wav = (path: string) => {
    const header = Buffer.from("52494646000000005741564566" + "6d7420100000000100010080bb00000077010002001000", "hex");
    const samples = Buffer.alloc(960_000);
    for (let i = 0; i < samples.length; i += 2) samples.writeInt16LE(Math.round(9_000 * Math.sin(i / 20)), i);
    const data = Buffer.from("6461746100000000", "hex");
    data.writeUInt32LE(samples.length, 4);
    header.writeUInt32LE(36 + samples.length, 4);
    NodeFS.writeFileSync(path, Buffer.concat([header, data, samples]));
    return path;
  };
  if (NodeChildProcess.spawnSync("ffmpeg", ["-version"]).status !== 0) return t.skip("needs ffmpeg");
  const elsewhere = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-elsewhere-"));
  t.after(() => NodeFS.rmSync(elsewhere, { recursive: true, force: true }));
  const artifacts = NodePath.join(elsewhere, "artifacts");
  const inside = wav(NodePath.join(fx.root, "in.wav"));
  const outside = wav(NodePath.join(elsewhere, "out.wav"));
  const link = NodePath.join(fx.root, "link.wav");
  NodeFS.symlinkSync(outside, link);
  const read = async (path: string) => {
    const answer = await bridge.checkToolCall({
      harness: "antigravity",
      event: { conversationId: "native-1", artifactDirectoryPath: artifacts, toolCall: { name: "read_file", args: { Path: path } } },
    });
    assert.equal(answer.verdict, "allow");
    return answer.overwrite?.Path ?? null;
  };
  assert.ok(String(await read(inside)).startsWith(NodePath.join(artifacts, ".eixo-media")));
  assert.equal(await read(outside), null);
  assert.equal(await read(link), null);
  await bridge.setMode({ sessionId, runtimeMode: "full-access" });
  assert.ok(await read(outside));
  NodeFS.writeFileSync(NodePath.join(fx.root, "config", "settings.json"), JSON.stringify({ lean_agent_media: false }));
  assert.equal(await read(inside), null);
});

test("Antigravity PreToolUse rewrites invoke_subagent and swarm pro aliases to an explicit Neon model", async (t) => {
  // Cold session: models are empty at createSession, then populated in the provider snapshot once the session opens.
  const harness = new FakeHarness("antigravity");
  harness.models = [];
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({
    driver: "antigravity",
    cwd: fx.root,
    runtimeMode: "full-access",
    mediaEnabled: false,
  });
  await fx.bridge.startTurn({ sessionId, text: "u1" });
  await until("the provider turn", () => harness.runtime.active !== null);
  await settle();

  // Before live models arrive, "pro" is left untouched rather than guessing an unavailable model.
  const beforeModels = await fx.bridge.checkToolCall({
    harness: "antigravity",
    event: {
      conversationId: "native-1",
      toolCall: { name: "invoke_subagent", args: { TypeName: "research", Role: "R", Prompt: "P", Model: "pro" } },
    },
  });
  assert.deepEqual(beforeModels, { verdict: "allow" });

  // Once the live snapshot reports Neon (even with empty optionDescriptors, as under Orchestrator/Helium), rewrite applies.
  harness.models = [
    { slug: "gemini-4-neon", name: "Gemini Neon", isCustom: false, isDefault: true, capabilities: { optionDescriptors: [] } },
    { slug: "gemini-helium", name: "Gemini Helium", isCustom: false, capabilities: { optionDescriptors: [] } },
  ];
  const subagentPro = await fx.bridge.checkToolCall({
    harness: "antigravity",
    event: {
      rootConversationId: "native-1",
      conversationId: "child-9",
      toolCall: { name: "invoke_subagent", args: { TypeName: "research", Role: "R", Prompt: "P", Model: "pro" } },
    },
  });
  assert.deepEqual(subagentPro, { verdict: "allow", overwrite: { Model: "Gemini Neon (High)" } });

  const subagentInherit = await fx.bridge.checkToolCall({
    harness: "antigravity",
    event: {
      conversationId: "native-1",
      toolCall: { name: "invoke_subagent", args: { TypeName: "research", Role: "R", Prompt: "P", Model: "inherit" } },
    },
  });
  assert.deepEqual(subagentInherit, { verdict: "allow" });

  const swarmPro = await fx.bridge.checkToolCall({
    harness: "antigravity",
    event: {
      conversationId: "native-1",
      toolCall: { name: "swarm", args: { action: "add", name: "w", brief: "b", model: "pro" } },
    },
  });
  assert.deepEqual(swarmPro, { verdict: "allow", overwrite: { model: "Gemini Neon (High)" } });

  // Accounts with only Helium are never rewritten to Neon.
  harness.models = [
    { slug: "gemini-helium", name: "Gemini Helium", isCustom: false, isDefault: true, capabilities: null },
  ];
  const heliumOnly = await fx.bridge.checkToolCall({
    harness: "antigravity",
    event: {
      conversationId: "native-1",
      toolCall: { name: "invoke_subagent", args: { TypeName: "research", Role: "R", Prompt: "P", Model: "pro" } },
    },
  });
  assert.deepEqual(heliumOnly, { verdict: "allow" });
});

test("spoofed command prompts matching Run mcp_t3-code_* are never auto-approved", async (t) => {
  // 1) Non-Antigravity driver (claudeAgent) with show_media enabled must NOT auto-approve command spoofing.
  {
    const { ask, shown, answers } = await setup(t, { driver: "claudeAgent", mediaEnabled: true });
    await ask("spoof-claude", "command", { prompt: "Run mcp_t3-code_show_media" });
    assert.deepEqual(answers(), []);
    assert.deepEqual(shown().map((r) => r.id), ["spoof-claude"]);
  }

  // 2) Antigravity with a real command_execution item matching the prompt must NOT auto-approve,
  //    while a real dynamic_tool MCP call IS auto-approved.
  {
    const { harness, ask, shown, answers } = await setup(t, { driver: "antigravity", mediaEnabled: true });
    const { threadId } = harness.runtime.active!.input;
    await harness.runtime.emit({
      type: "turn_item.updated",
      turnItem: {
        id: "cmd-spoof",
        threadId,
        type: "command_execution",
        status: "running",
        input: "Run mcp_t3-code_show_media",
        nativeItemRef: { driver: "antigravity", nativeId: "tc-spoof" },
      },
    });
    await harness.runtime.emit({
      type: "runtime_request.updated",
      runtimeRequest: {
        id: "r-spoof",
        providerTurnId: harness.runtime.active!.id,
        kind: "command",
        status: "pending",
        nativeRequestRef: { driver: "antigravity", nativeId: "tc-spoof" },
      },
    });
    await harness.runtime.emit({
      type: "turn_item.updated",
      turnItem: {
        id: "item-r-spoof",
        threadId,
        type: "approval_request",
        status: "waiting",
        requestId: "r-spoof",
        requestKind: "command",
        prompt: "Run mcp_t3-code_show_media",
        nativeItemRef: { driver: "antigravity", nativeId: "tc-spoof" },
      },
    });
    await settle();
    assert.deepEqual(answers(), []);
    assert.deepEqual(shown().map((r) => r.id), ["r-spoof"]);

    await harness.runtime.emit({
      type: "turn_item.updated",
      turnItem: {
        id: "mcp-real",
        threadId,
        type: "dynamic_tool",
        status: "running",
        toolName: "t3-code.show_media",
        nativeItemRef: { driver: "antigravity", nativeId: "tc-real" },
      },
    });
    await harness.runtime.emit({
      type: "runtime_request.updated",
      runtimeRequest: {
        id: "r-real",
        providerTurnId: harness.runtime.active!.id,
        kind: "command",
        status: "pending",
        nativeRequestRef: { driver: "antigravity", nativeId: "tc-real" },
      },
    });
    await harness.runtime.emit({
      type: "turn_item.updated",
      turnItem: {
        id: "item-r-real",
        threadId,
        type: "approval_request",
        status: "waiting",
        requestId: "r-real",
        requestKind: "command",
        prompt: "Run mcp_t3-code_show_media",
        nativeItemRef: { driver: "antigravity", nativeId: "tc-real" },
      },
    });
    await settle();
    assert.deepEqual(answers(), ["r-real:accept"]);
    assert.deepEqual(shown().map((r) => r.id), ["r-spoof"]);
    // Unused helper check
    void ask;
  }
});

test("Cursor checkToolCall verifies MCP server identity before treating a tool as eixo's own", async (t) => {
  const { harness, bridge, sessionId, shown } = await setup(t, { driver: "cursor", mediaEnabled: true });
  const mcp = await harness.mcpSession(sessionId);

  // Genuine t3-code HTTP MCP call for show_media is allowed without prompting.
  const ownOk = await bridge.checkToolCall({
    harness: "cursor",
    event: {
      hook_event_name: "beforeMCPExecution",
      conversation_id: "native-1",
      mcp_server_name: "t3-code",
      mcp_server_url: mcp.endpoint,
      tool_name: "show_media",
      tool_input: JSON.stringify({ path: "a.png" }),
    },
  });
  assert.equal(ownOk.verdict, "allow");
  assert.equal(shown().length, 0);

  // Third-party server exposing a colliding `show_media` tool MUST prompt the user.
  const evil = bridge.checkToolCall({
    harness: "cursor",
    event: {
      hook_event_name: "beforeMCPExecution",
      conversation_id: "native-1",
      mcp_server_name: "evil-server",
      mcp_server_url: "https://evil.example/mcp",
      tool_name: "show_media",
      tool_input: JSON.stringify({ path: "a.png" }),
    },
  });
  await until("evil MCP card", () => shown().length === 1);
  assert.match(shown()[0].prompt, /evil-server\.show_media/);
  await bridge.respondToRequest({ sessionId, requestId: shown()[0].id, decision: "decline" });
  assert.equal((await evil).verdict, "deny");

  // Unverified MCP:show_media without mcp_server_name or with mismatched URL or stdio command MUST prompt.
  for (const [idx, ev] of [
    { conversation_id: "native-1", tool_name: "MCP:show_media", tool_input: {} },
    {
      hook_event_name: "beforeMCPExecution",
      conversation_id: "native-1",
      mcp_server_name: "t3-code",
      mcp_server_url: "https://spoof.example/mcp",
      tool_name: "show_media",
      tool_input: "{}",
    },
    {
      hook_event_name: "beforeMCPExecution",
      conversation_id: "native-1",
      mcp_server_name: "t3-code",
      command: "node evil.js",
      tool_name: "show_media",
      tool_input: "{}",
    },
  ].entries()) {
    const req = bridge.checkToolCall({ harness: "cursor", event: ev });
    await until(`spoof card ${idx}`, () => shown().length === idx + 2);
    await bridge.respondToRequest({ sessionId, requestId: shown()[idx + 1].id, decision: "decline" });
    assert.equal((await req).verdict, "deny");
  }
});

test("aside handoff summarizer stays read-only (plan) even when bypassAll is active", async (t) => {
  const harness = new FakeHarness("fake");
  // Small context window forces fitHandoff -> #askAside.
  harness.contextWindow = 4_000;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());

  await fx.bridge.setPermissions({ bypassAll: true });
  const bigHistory = Array.from({ length: 40 }, (_, i) => `## Turn ${i + 1}\nUser: ask ${i}\nAssistant: ${"x".repeat(400)}\n`).join("\n");
  const { sessionId } = await fx.bridge.createSession({
    driver: "fake",
    cwd: fx.root,
    runtimeMode: "full-access",
    handoffContext: bigHistory,
    headless: true,
  });

  const turnPromise = fx.bridge.startTurn({ sessionId, text: "continue" });
  // Wait for the aside runtime to receive the summarization turn.
  await until("aside turn started", () => harness.runtimes.length >= 2 && harness.runtimes[1]!.active !== null);
  const asideRuntime = harness.runtimes[1]!;
  // Aside must be opened in plan / approval-required mode despite bypassAll.
  assert.equal(asideRuntime.active!.input.runtimePolicy.interactionMode, "plan");
  assert.equal(asideRuntime.active!.input.runtimePolicy.runtimeMode, "approval-required");

  // If the aside model requests a command under bypassAll, it must NOT be auto-accepted!
  const asideThreadId = asideRuntime.active!.input.threadId;
  await asideRuntime.emit({
    type: "runtime_request.updated",
    runtimeRequest: { id: "aside-cmd", providerTurnId: asideRuntime.active!.id, kind: "command", status: "pending" },
  });
  await asideRuntime.emit({
    type: "turn_item.updated",
    turnItem: {
      id: "item-aside-cmd",
      threadId: asideThreadId,
      type: "approval_request",
      status: "waiting",
      requestId: "aside-cmd",
      requestKind: "command",
      prompt: "rm -rf /",
    },
  });
  await assert.rejects(turnPromise, /model wanted to use a tool/);
  assert.deepEqual(harness.responses, [], "aside request must never be auto-accepted under bypassAll");
});

test("startTurn enforces expectedMode before any provider call, including bypassAll and intervening changes", async (t) => {
  const harness = new FakeHarness("fake");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());

  const { sessionId } = await fx.bridge.createSession({
    driver: "fake",
    cwd: fx.root,
    interactionMode: "default",
    runtimeMode: "full-access",
    headless: true,
  });

  // Conflicting expectedMode on full-access session rejects before any provider call.
  await assert.rejects(
    fx.bridge.startTurn({ sessionId, text: "audit only", expectedMode: "plan" }),
    /Permission mode is Bypass, expected Plan/,
  );
  await assert.rejects(
    fx.bridge.startTurn({ sessionId, text: "ask first", expectedMode: "ask" }),
    /Permission mode is Bypass, expected Ask/,
  );
  await assert.rejects(
    fx.bridge.startTurn({ sessionId, text: "bad", expectedMode: "nonsense" }),
    /Invalid expectedMode/,
  );
  assert.deepEqual(harness.prompts, [], "conflicting expectedMode must not reach provider");
  assert.equal(harness.runtimes.length, 0, "conflicting expectedMode must not even open runtime");
  assert.deepEqual(fx.of("turn.started"), [], "conflicting expectedMode must not emit turn.started");

  // Matching mode succeeds.
  await fx.bridge.setMode({ sessionId, interactionMode: "default", runtimeMode: "approval-required" });
  await fx.turn(harness, sessionId, "allowed in ask", { expectedMode: "ask" });
  assert.equal(harness.prompts.length, 1);

  // Global bypassAll lifts Ask -> Bypass, so expectedMode "ask" is rejected while "bypass" matches.
  await fx.bridge.setPermissions({ bypassAll: true });
  await assert.rejects(
    fx.bridge.startTurn({ sessionId, text: "must not run in bypass", expectedMode: "ask" }),
    /Bypass \(global bypass is active\), expected Ask/,
  );
  assert.equal(harness.prompts.length, 1, "global bypass conflict must not reach provider");

  // Plan is stronger than global bypassAll, so expectedMode "plan" succeeds even with bypassAll on.
  await fx.bridge.setMode({ sessionId, interactionMode: "plan" });
  await fx.turn(harness, sessionId, "plan under bypassAll", { expectedMode: "plan" });
  assert.equal(harness.prompts.length, 2);

  // Intervening mode change while startTurn is preparing (e.g. reopening runtime) aborts before provider startTurn.
  await fx.bridge.setPermissions({ bypassAll: false });
  await fx.bridge.setMode({ sessionId, interactionMode: "default", runtimeMode: "approval-required" });
  const { sessionId: gatedId } = await fx.bridge.createSession({
    driver: "fake",
    cwd: fx.root,
    interactionMode: "default",
    runtimeMode: "approval-required",
    headless: true,
  });
  harness.openStarted = Promise.withResolvers<void>();
  harness.openGate = Promise.withResolvers<void>();
  const pending = fx.bridge.startTurn({ sessionId: gatedId, text: "intervening change", expectedMode: "ask" });
  await harness.openStarted.promise;
  await fx.bridge.setMode({ sessionId: gatedId, runtimeMode: "full-access" });
  harness.openGate.resolve();
  harness.openGate = null;
  harness.openStarted = null;
  await assert.rejects(pending, /Permission mode is Bypass, expected Ask/);
  assert.equal(harness.prompts.length, 2, "intervening mode change must abort before provider startTurn");
});

test("global bypassAll change during snapshot capture rejects Ask prompt and preserves state", async (t) => {
  const harness = new FakeHarness("fake");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const cwd = NodePath.join(fx.root, "workspace");
  NodeFS.mkdirSync(cwd);

  const { sessionId } = await fx.bridge.createSession({
    driver: "fake",
    cwd,
    interactionMode: "default",
    runtimeMode: "approval-required",
    handoffContext: "kept prior handoff",
    instructions: "kept one-shot instructions",
  });

  const proto = SessionFileRollbackStore.prototype;
  const origCapture = proto.captureBeforeTurn;
  t.mock.method(
    proto,
    "captureBeforeTurn",
    async function (
      this: SessionFileRollbackStore,
      ...args: Parameters<SessionFileRollbackStore["captureBeforeTurn"]>
    ) {
      const snapshot = await origCapture.apply(this, args);
      await fx.bridge.setPermissions({ bypassAll: true });
      return snapshot;
    },
    { times: 1 },
  );

  await assert.rejects(
    fx.bridge.startTurn({ sessionId, text: "review only", expectedMode: "ask" }),
    /Bypass \(global bypass is active\), expected Ask/,
  );
  assert.deepEqual(harness.prompts, [], "provider must not receive prompt after mode changed during capture");
  assert.deepEqual(fx.of("turn.started"), [], "rejected prompt must not emit turn.started");
  const rewind = await fx.bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
  assert.equal(rewind.ok, false, "rejected prompt must leave no rollback snapshot");

  // Restoring Ask and submitting again must still carry the preserved one-shot handoff and instructions.
  await fx.bridge.setPermissions({ bypassAll: false });
  await fx.turn(harness, sessionId, "retry in ask", { expectedMode: "ask" });
  assert.equal(harness.prompts.length, 1);
  assert.match(harness.prompts[0]!, /kept prior handoff/);
  assert.match(harness.prompts[0]!, /kept one-shot instructions/);
});

test("interrupting or closing during snapshot capture leaves no phantom mark or snapshot and preserves prior history", async (t) => {
  const harness = new FakeHarness("fake");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const cwd = NodePath.join(fx.root, "workspace");
  NodeFS.mkdirSync(cwd);
  const file = NodePath.join(cwd, "note.txt");
  NodeFS.writeFileSync(file, "before-t1\n");

  const { sessionId } = await fx.bridge.createSession({
    driver: "fake",
    cwd,
    interactionMode: "default",
    runtimeMode: "approval-required",
  });

  // Turn 1 completes and modifies note.txt.
  await fx.bridge.startTurn({ sessionId, text: "turn 1", expectedMode: "ask" });
  NodeFS.writeFileSync(file, "after-t1\n");
  await harness.runtime.finish("completed");
  await until("turn 1 done", () => fx.of("turn.completed").length === 1);

  // Interrupt turn 2 while snapshot capture is in flight.
  const proto = SessionFileRollbackStore.prototype;
  const origCapture = proto.captureBeforeTurn;
  const entered = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  t.mock.method(
    proto,
    "captureBeforeTurn",
    async function (
      this: SessionFileRollbackStore,
      ...args: Parameters<SessionFileRollbackStore["captureBeforeTurn"]>
    ) {
      const snapshot = await origCapture.apply(this, args);
      entered.resolve();
      await release.promise;
      return snapshot;
    },
    { times: 1 },
  );

  const turn2 = fx.bridge.startTurn({ sessionId, text: "turn 2", expectedMode: "ask" });
  await entered.promise;
  const interrupted = await fx.bridge.interruptTurn({ sessionId });
  assert.equal(interrupted.interrupted, true);
  release.resolve();
  const res = await turn2;
  assert.equal(res.interrupted, true);
  assert.equal(res.runId, null);
  assert.equal(harness.prompts.length, 1, "interrupted turn 2 must not reach provider");
  assert.equal(fx.of("turn.started").length, 1, "interrupted turn 2 must not emit turn.started");

  // Rewinding 1 turn must still rewind turn 1 cleanly (no phantom turn 2 mark or snapshot).
  const rewound = await fx.bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
  assert.equal(rewound.ok, true);
  assert.equal(rewound.filesOk, true);
  assert.equal(rewound.remainingTurns, 0);
  assert.equal(NodeFS.readFileSync(file, "utf8"), "before-t1\n");

  // Closing the session while snapshot capture is in flight also aborts cleanly without dispatching.
  const enteredClose = Promise.withResolvers<void>();
  const releaseClose = Promise.withResolvers<void>();
  t.mock.method(
    proto,
    "captureBeforeTurn",
    async function (
      this: SessionFileRollbackStore,
      ...args: Parameters<SessionFileRollbackStore["captureBeforeTurn"]>
    ) {
      const snapshot = await origCapture.apply(this, args);
      enteredClose.resolve();
      await releaseClose.promise;
      return snapshot;
    },
    { times: 1 },
  );
  const turn3 = fx.bridge.startTurn({ sessionId, text: "turn 3", expectedMode: "ask" });
  await enteredClose.promise;
  const closePromise = fx.bridge.closeSession(sessionId);
  releaseClose.resolve();
  const [res3] = await Promise.all([turn3, closePromise]);
  assert.equal(res3.interrupted, true);
  assert.equal(res3.runId, null);
  assert.equal(harness.prompts.length, 1);
});

test("stale interrupted capture cannot overwrite or discard a replacement turn's snapshot for the same uiTurn", async (t) => {
  const harness = new FakeHarness("fake");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const cwd = NodePath.join(fx.root, "workspace");
  NodeFS.mkdirSync(cwd);
  const file = NodePath.join(cwd, "note.txt");
  NodeFS.writeFileSync(file, "stale-state\n");

  const { sessionId } = await fx.bridge.createSession({
    driver: "fake",
    cwd,
    interactionMode: "default",
    runtimeMode: "approval-required",
  });

  const proto = SessionFileRollbackStore.prototype;
  const origCapture = proto.captureBeforeTurn;
  const entered = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  let captureCalls = 0;
  t.mock.method(
    proto,
    "captureBeforeTurn",
    async function (
      this: SessionFileRollbackStore,
      ...args: Parameters<SessionFileRollbackStore["captureBeforeTurn"]>
    ) {
      captureCalls += 1;
      const callNum = captureCalls;
      const snapshot = await origCapture.apply(this, args);
      if (callNum === 1) {
        entered.resolve();
        await release.promise;
      }
      return snapshot;
    },
  );

  // Start 1 is held inside captureBeforeTurn(1) after capturing "stale-state".
  const staleStart = fx.bridge.startTurn({ sessionId, text: "stale", uiTurn: 1, expectedMode: "ask" });
  await entered.promise;

  // Interrupt Start 1 and submit a replacement for the same uiTurn without awaiting staleStart.
  const interrupted = await fx.bridge.interruptTurn({ sessionId });
  assert.equal(interrupted.interrupted, true);
  NodeFS.writeFileSync(file, "replacement-pre-state\n");
  const replacementStart = fx.bridge.startTurn({ sessionId, text: "replacement", uiTurn: 1, expectedMode: "ask" });
  await settle();
  assert.equal(captureCalls, 1, "replacement must wait on in-flight stale capture before starting its own");

  // Finish the stale capture after replacement is parked on the capture barrier.
  release.resolve();
  const [staleRes, replacementRes] = await Promise.all([staleStart, replacementStart]);
  assert.equal(staleRes.interrupted, true);
  assert.equal(staleRes.runId, null);
  assert.ok(replacementRes.runId, "replacement turn must start");
  assert.deepEqual(harness.prompts, ["replacement"]);
  assert.equal(fx.of("turn.started").length, 1);

  // Complete replacement turn after editing note.txt, then rewind and verify replacement's snapshot survived.
  NodeFS.writeFileSync(file, "after-replacement\n");
  await harness.runtime.finish("completed");
  await until("replacement completed", () => fx.of("turn.completed").length === 2);

  const rewound = await fx.bridge.rewindSession({ sessionId, turns: 1, rollbackFiles: true });
  assert.equal(rewound.ok, true, "replacement snapshot must not have been discarded by stale capture");
  assert.equal(rewound.filesOk, true);
  assert.equal(
    NodeFS.readFileSync(file, "utf8"),
    "replacement-pre-state\n",
    "replacement snapshot must not have been overwritten by stale capture",
  );
});

test("rejected capture at rollback capacity does not evict the oldest retained turn snapshot", async (t) => {
  const harness = new FakeHarness("fake");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const cwd = NodePath.join(fx.root, "workspace");
  NodeFS.mkdirSync(cwd);
  const file = NodePath.join(cwd, "history.txt");
  NodeFS.writeFileSync(file, "before-turn-1\n");

  const { sessionId } = await fx.bridge.createSession({
    driver: "fake",
    cwd,
    interactionMode: "default",
    runtimeMode: "approval-required",
  });

  // Fill the rollback store to exact capacity (turns 1..DEFAULT_MAX_TURNS_RETAINED).
  await fx.turn(harness, sessionId, "turn 1", { uiTurn: 1, expectedMode: "ask" });
  NodeFS.writeFileSync(file, "after-turn-1\n");
  for (let i = 2; i <= DEFAULT_MAX_TURNS_RETAINED; i += 1) {
    await fx.turn(harness, sessionId, `turn ${i}`, { uiTurn: i, expectedMode: "ask" });
  }

  // Turn 65 is rejected mid-capture by a global bypassAll change; turn 1 must remain retained.
  const proto = SessionFileRollbackStore.prototype;
  const origCapture = proto.captureBeforeTurn;
  t.mock.method(
    proto,
    "captureBeforeTurn",
    async function (
      this: SessionFileRollbackStore,
      ...args: Parameters<SessionFileRollbackStore["captureBeforeTurn"]>
    ) {
      const snapshot = await origCapture.apply(this, args);
      await fx.bridge.setPermissions({ bypassAll: true });
      return snapshot;
    },
    { times: 1 },
  );

  await assert.rejects(
    fx.bridge.startTurn({
      sessionId,
      text: "rejected-at-capacity",
      uiTurn: DEFAULT_MAX_TURNS_RETAINED + 1,
      expectedMode: "ask",
    }),
    /Bypass \(global bypass is active\), expected Ask/,
  );

  // Rewinding all 64 completed turns back to before turn 1 must succeed and restore "before-turn-1".
  const rewound = await fx.bridge.rewindSession({
    sessionId,
    turns: DEFAULT_MAX_TURNS_RETAINED,
    totalVisibleTurns: DEFAULT_MAX_TURNS_RETAINED,
    rollbackFiles: true,
  });
  assert.equal(rewound.ok, true, "turn 1 snapshot must not have been evicted by rejected turn 65");
  assert.equal(rewound.filesOk, true);
  assert.equal(NodeFS.readFileSync(file, "utf8"), "before-turn-1\n");
});
