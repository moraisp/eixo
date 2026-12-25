// How the rules of a session reach its harness, and when they are read.
import assert from "node:assert/strict";
import * as NodeEvents from "node:events";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeStream from "node:stream";
import test, { type TestContext } from "node:test";

import * as Effect from "effect/Effect";

import { ClaudeAgentSdkQueryRunner } from "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterSupport.ts";
import { CodexAppServerClientFactory } from "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters/CodexAdapterSupport.ts";
import { resolvePiLaunchArgs } from "../../vendor/t3code/packages/provider-pi/src/server/mcpInjection.ts";
import { buildRuntimeInstructions } from "../src/tuiRuntimeInstructions.ts";
import { BridgeFixture, FakeHarness, until } from "./fakeDriver.ts";

/** A session that is an executor by default, so that only the rules of the test are in it. */
async function setup(t: TestContext, kind = "fake", over = {}) {
  const harness = new FakeHarness(kind);
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const dir = NodePath.join(fx.root, "config", "rules");
  NodeFS.mkdirSync(dir);
  const write = (id: string, text: string) => NodeFS.writeFileSync(NodePath.join(dir, `${id}.md`), text);
  const open = async (extra = {}) =>
    (await fx.bridge.createSession({ driver: kind, cwd: "/tmp", headless: true, parentSessionId: "lead", ...extra })).sessionId;
  return { harness, fx, bridge: fx.bridge, write, open, sessionId: await open(over) };
}

const block = (id: string, text: string) => new RegExp(`^<eixo_rules>\\n[^\\n]+\\n\\n## ${id}\\n${text}\\n</eixo_rules>$`, "u");

for (const kind of ["opencode", "cursor", "acpRegistry", "antigravity"]) {
  test(`${kind} finds the rules in its policy, and the prompt has none`, async (t) => {
    const { harness, fx, bridge, write, sessionId } = await setup(t, kind);
    write("pnpm", "Use pnpm.");
    await fx.turn(harness, sessionId, "one");
    assert.deepEqual(harness.prompts, ["one"]);
    assert.match(harness.rules[0]!, block("pnpm", "Use pnpm\\."));
    const sent = buildRuntimeInstructions({ harness: kind, runtimePolicy: harness.policy });
    assert.equal(sent.split("<eixo_rules>").length, 2);
    const { rules } = bridge.inspectSessionContext(sessionId);
    assert.deepEqual([rules.applied, rules.skipped, rules.bytes], [["pnpm"], [], Buffer.byteLength(harness.rules[0]!)]);
  });
}

test("Pi is started with the rules in a file, and sessions with the same rules share it", async (t) => {
  const { harness, fx, write, open, sessionId } = await setup(t, "pi");
  write("pnpm", "Use pnpm.");
  await fx.turn(harness, sessionId, "one");
  await fx.turn(harness, await open(), "two");
  assert.deepEqual(harness.prompts, ["one", "two"]);
  assert.equal(harness.launches.length, 2, "the usual one and the one with rules");
  const parsed = resolvePiLaunchArgs(harness.launches[1]!);
  assert.ok(parsed.ok);
  assert.equal(parsed.args[0], "--append-system-prompt");
  assert.match(NodeFS.readFileSync(parsed.args[1]!, "utf8"), block("pnpm", "Use pnpm\\."));

  write("pnpm", "Use npm.");
  await fx.turn(harness, await open(), "three");
  assert.equal(harness.launches.length, 3);
});

test("Claude gets the rules at the end of its system prompt, but its helpers do not", async (t) => {
  const { harness, fx, write, sessionId } = await setup(t, "claudeAgent");
  write("pnpm", "Use pnpm.");
  await fx.turn(harness, sessionId, "one");
  assert.deepEqual(harness.prompts, ["one"]);

  const started = async (extra: object) => {
    let input = "";
    const spawnClaudeCodeProcess = () => {
      const stdin = new NodeStream.PassThrough();
      stdin.on("data", (chunk) => (input += String(chunk)));
      return Object.assign(new NodeEvents.EventEmitter(), {
        stdin,
        stdout: new NodeStream.PassThrough(),
        killed: false,
        exitCode: null,
        kill: () => true,
      });
    };
    const options = {
      model: "m1",
      tools: [],
      permissionMode: "default",
      cwd: "/tmp",
      env: {},
      systemPrompt: { type: "preset", preset: "claude_code", append: "upstream says" },
      pathToClaudeCodeExecutable: "/nowhere/claude",
      spawnClaudeCodeProcess,
    };
    const open = Effect.gen(function* () {
      const runner: any = yield* ClaudeAgentSdkQueryRunner;
      yield* runner.open({ options, threadId: `thread:${sessionId}`, providerSessionId: "p", ...extra });
      yield* Effect.promise(() => until("Claude to be told", () => input.includes("\n")));
    });
    await Effect.runPromise(Effect.scoped(open).pipe(Effect.provide(harness.services)) as Effect.Effect<void>);
    return JSON.parse(input.split("\n")[0]!).request.appendSystemPrompt as string;
  };
  const append = await started({});
  assert.ok(append.startsWith("upstream says\n\n<eixo_rules>\n"), append);
  assert.equal(append.split("Use pnpm.").length, 2);
  assert.equal(await started({ untracked: true }), "upstream says");
});

/** An app-server that answers everything and writes down what it was asked. */
const FAKE_CODEX = `#!${process.execPath}
if (process.argv.at(-1).startsWith("--")) process.exit();
const fs = require("node:fs");
require("node:readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  if (method === "turn/start") fs.appendFileSync(__filename + ".log", JSON.stringify(params) + "\\n");
  if (id === undefined) return;
  const turn = { id: "t", items: [], status: "inProgress", error: null };
  process.stdout.write(JSON.stringify({ id, result: { turn } }) + "\\n");
});
`;

test("Codex sessions on one app-server each get their own rules, whoever opened it", async (t) => {
  const { harness, fx, bridge, write, open, sessionId: lead } = await setup(t, "codex", {
    headless: false,
    parentSessionId: undefined,
  });
  harness.shared = true;
  harness.unloads.push = (done) => (done!(), 0);
  write("pnpm", "Use pnpm.");
  write("lead", "---\nsessions: interactive\n---\nDelegate.");
  const executor = await open({ parentSessionId: lead });
  const print = await open({ parentSessionId: undefined });
  for (const sessionId of [lead, executor, print]) {
    await bridge.startTurn({ sessionId, text: "go" });
    await harness.runtime.finish();
    await until("the turn to end", () => !bridge.hasActiveWork);
  }
  assert.equal(harness.runtimes.length, 1);
  assert.ok(harness.prompts.every((prompt) => prompt === "go"));

  const native = (sessionId: string) => bridge.inspectSessionContext(sessionId).nativeThreadId!;
  const binary = NodePath.join(fx.root, "codex.cjs");
  NodeFS.writeFileSync(binary, FAKE_CODEX, { mode: 0o755 });
  const send = Effect.gen(function* () {
    const factory: any = yield* CodexAppServerClientFactory;
    const client = yield* factory.open({
      instanceId: "codex",
      threadId: `thread:${lead}`,
      providerSessionId: "p",
      runtimePolicy: {},
      settings: { binaryPath: binary, launchArgs: "", homePath: "" },
      environment: process.env,
    });
    const own = { t3_code_runtime: { kind: "application", value: "runtime" } };
    yield* client.request("turn/start", { threadId: native(lead), input: [], additionalContext: own });
    yield* client.raw.request("turn/start", { threadId: native(executor), input: [] });
    yield* client.raw.request("turn/start", { threadId: native(print), input: [] });
    yield* client.raw.request("turn/start", { threadId: "a subagent", input: [] });
  });
  await Effect.runPromise(Effect.scoped(send).pipe(Effect.provide(harness.services)) as Effect.Effect<void>);
  const [first, second, ...rest] = NodeFS.readFileSync(`${binary}.log`, "utf8").trim().split("\n").map((l) => JSON.parse(l));

  assert.deepEqual(Object.keys(first.additionalContext), ["t3_code_runtime", "eixo_rules_01"]);
  assert.equal(first.additionalContext.t3_code_runtime.value, "runtime");
  assert.match(first.additionalContext.eixo_rules_01.value, /## agent_spawning\n[\s\S]*## lead\nDelegate\.[\s\S]*## pnpm\nUse pnpm\.$/u);
  assert.deepEqual(Object.keys(second.additionalContext), ["eixo_rules_01"]);
  assert.match(second.additionalContext.eixo_rules_01.value, /^Standing instructions[^#]*## pnpm\nUse pnpm\.$/u);
  assert.deepEqual(rest.map((turn) => turn.additionalContext), [undefined, undefined], "neither -p nor a stranger");
});

test("a rule counts when it was there before the first prompt, and else from the next session", async (t) => {
  const { harness, fx, bridge, write, open, sessionId } = await setup(t);
  write("a", "one");
  write("a", "two");
  assert.equal(bridge.listRules({ sessionId }).taken, false);
  await fx.turn(harness, sessionId, "first");
  assert.match(harness.rules[0]!, block("a", "two"));

  write("a", "three");
  await fx.turn(harness, sessionId, "second");
  await bridge.interruptTurn({ sessionId, force: true });
  await fx.turn(harness, sessionId, "reopened");
  assert.equal(harness.runtimes.length, 2);
  assert.deepEqual(harness.rules, [harness.rules[0], harness.rules[0], harness.rules[0]]);
  const row = bridge.listRules({ sessionId }).rules.find((r) => r.id === "a")!;
  assert.deepEqual([row.inSession, row.pending, row.text], [true, true, "three"]);

  await fx.turn(harness, await open(), "new");
  assert.match(harness.rules.at(-1)!, block("a", "three"));
  await bridge.switchHarness({ sessionId, driver: "fake", carryContext: false });
  await fx.turn(harness, sessionId, "switched");
  assert.match(harness.rules.at(-1)!, block("a", "three"));
});

test("a fork keeps the rules of its source", async (t) => {
  const { harness, fx, bridge, write, sessionId } = await setup(t);
  write("a", "one");
  await fx.turn(harness, sessionId, "first");
  write("a", "two");
  const fork = await bridge.forkSession({ sessionId });
  await fx.turn(harness, fork.sessionId, "forked");
  assert.equal(harness.rules[1], harness.rules[0]);
});

test("a resumed Claude conversation awaits a compaction until its rules count", async (t) => {
  const { harness, fx, bridge, open, sessionId: fresh } = await setup(t, "claudeAgent");
  harness.canCompact = true;
  const awaits = (sessionId: string) => bridge.listRules({ sessionId }).awaitsCompaction;
  const compact = async (sessionId: string) => {
    await fx.turn(harness, sessionId, "go");
    await bridge.compactSession({ sessionId });
    const { input, id } = harness.runtime.active!;
    const item = { id: "compaction", type: "compaction", threadId: input.threadId, runId: input.runId, providerTurnId: id };
    await harness.runtime.emit({ type: "turn_item.updated", turnItem: { ...item, status: "completed" } });
    await harness.runtime.finish();
    await until("the compaction to end", () => !bridge.hasActiveWork);
  };
  await fx.turn(harness, fresh, "one");
  assert.equal(awaits(fresh), false);
  assert.equal(bridge.listRules({ driver: "claude" }).awaitsCompaction, false);

  const resumed = await open({ nativeThreadId: "old" });
  assert.equal(awaits(resumed), true);
  assert.equal(bridge.toggleRule({ id: "show_media", enabled: true, sessionId: resumed }).awaitsCompaction, true);
  await fx.turn(harness, resumed, "one");
  assert.equal(awaits(resumed), true);

  const forkOf = async (sessionId: string) => (await bridge.forkSession({ sessionId, closeSource: false })).sessionId;
  assert.equal(awaits(await forkOf(resumed)), true);
  assert.equal(awaits(await forkOf(fresh)), false);
  await compact(resumed);
  assert.equal(awaits(resumed), false);
  assert.equal(awaits(await forkOf(resumed)), false);
});

test("a resumed Claude conversation that gives way to a new one awaits nothing", async (t) => {
  const { harness, fx, bridge, open } = await setup(t, "claudeAgent");
  const awaits = (sessionId: string) => bridge.listRules({ sessionId }).awaitsCompaction;
  const extra = { nativeThreadId: "old", handoffContext: "User: hello" };
  const rewound = await open(extra);
  await bridge.rewindSession({ sessionId: rewound, turns: 1, totalVisibleTurns: 2, keptTranscriptSummary: "User: hello" });
  assert.equal(awaits(rewound), false);

  const lost = await open(extra);
  harness.failResume = true;
  await fx.turn(harness, lost, "one");
  assert.equal(awaits(lost), false);
});

test("no other harness awaits a compaction", async (t) => {
  const { bridge, open } = await setup(t, "codex");
  const sessionId = await open({ nativeThreadId: "old" });
  assert.equal(bridge.listRules({ sessionId }).awaitsCompaction, false);
});

test("a session that sums up a conversation for a handoff has no rules", async (t) => {
  const from = new FakeHarness("from");
  const to = new FakeHarness("to");
  to.contextWindow = 8_000;
  const fx = new BridgeFixture(from, to);
  t.after(() => fx.dispose());
  const { sessionId } = await fx.bridge.createSession({ driver: "from", cwd: "/tmp" });
  await fx.bridge.switchHarness({ sessionId, driver: "to", transcriptSummary: "word ".repeat(12_000) });
  const start = fx.bridge.startTurn({ sessionId, text: "go on" });
  for (let n = 0; ; n++) {
    await until("a prompt", () => to.prompts.length > n);
    if (to.prompts[n]!.endsWith("go on")) break;
    assert.equal(to.rules[n], null);
    const runtime = to.runtime;
    const { input, id } = runtime.active!;
    await runtime.emit({
      type: "turn_item.updated",
      turnItem: {
        id: `answer-${n}`,
        type: "assistant_message",
        threadId: input.threadId,
        runId: input.runId,
        providerTurnId: id,
        status: "completed",
        streaming: false,
        text: "SUMMARY",
      },
    });
    await runtime.finish();
  }
  await start;
  assert.ok(to.rules.length > 1, "there was a summary");
  assert.match(to.rules.at(-1)!, /## agent_spawning/u);
});

test("only an interactive session tells of new and broken rules, and once", async (t) => {
  const { harness, fx, bridge, write, open, sessionId: executor } = await setup(t);
  write("mine", "x");
  write("typo", "---\nharnesses: cluade\n---\nx");
  await fx.turn(harness, executor, "one");
  await fx.turn(harness, await open({ parentSessionId: undefined }), "print");
  assert.deepEqual(fx.of("session.rules"), []);
  assert.equal(NodeFS.existsSync(NodePath.join(fx.root, "config", "rules.json")), false);

  const user = { headless: false, parentSessionId: undefined };
  await fx.turn(harness, await open(user), "one");
  const skipped = [{ id: "typo", reason: "Unknown harness `cluade`." }];
  assert.deepEqual(fx.of("session.rules"), [{ skipped, changed: [{ id: "mine", isNew: true }] }]);

  bridge.toggleRule({ id: "typo", enabled: false });
  await fx.turn(harness, await open(user), "one");
  assert.equal(fx.of("session.rules").length, 1);
  write("mine", "y");
  await fx.turn(harness, await open(user), "one");
  assert.deepEqual(fx.of("session.rules").at(-1), { skipped: [], changed: [{ id: "mine", isNew: false }] });
});

test("switching a rule answers with the new list, also without a session", async (t) => {
  const { bridge, write, sessionId } = await setup(t, "claudeAgent");
  write("mine", "x");
  const off = bridge.toggleRule({ id: "mine", enabled: false, sessionId });
  assert.deepEqual([off.driver, off.channel, off.usedBytes], ["claudeAgent", "system_prompt", 0]);
  assert.equal(off.rules.find((r) => r.id === "mine")!.state, "off");
  const on = bridge.toggleRule({ id: "mine", enabled: true, driver: "agy" });
  assert.deepEqual([on.driver, on.taken], ["antigravity", false]);
  assert.equal(on.rules.find((r) => r.id === "mine")!.state, "on");
  assert.equal(bridge.listRules({}).driver, null);
  assert.throws(() => bridge.toggleRule({ id: "nobody", enabled: true }), /no rule named/);
});

test("a rule that is switched while the first prompt is typed still counts for it", async (t) => {
  const { harness, fx, bridge, write, sessionId } = await setup(t);
  write("pnpm", "Use pnpm.");
  await bridge.warmSession({ sessionId });
  bridge.toggleRule({ id: "pnpm", enabled: false, sessionId });
  await fx.turn(harness, sessionId, "one");
  assert.deepEqual(harness.rules, [null]);
});
