// The skill that comes with eixo: how each harness gets it, and that it is listed like the others.
import assert from "node:assert/strict";
import * as NodeChildProcess from "node:child_process";
import * as NodeEvents from "node:events";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeStream from "node:stream";
import test, { type TestContext } from "node:test";

import * as Effect from "effect/Effect";

import { ClaudeAgentSdkQueryRunner } from "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterSupport.ts";
import { CodexAppServerClientFactory } from "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters/CodexAdapterSupport.ts";
import { resolvePiLaunchArgs } from "../../vendor/t3code/packages/provider-pi/src/server/mcpInjection.ts";
import { openCodeConfigDir, syncAntigravitySkill } from "../src/customizeSkill.ts";
import { stripT3PromptInstructions } from "../src/tuiOrchestrationInstructions.ts";
import { resolveTuiPaths } from "../src/tuiProviderHost.ts";
import { BridgeFixture, FakeHarness, until } from "./fakeDriver.ts";

const NAME = "customize-eixo";
const ROLE = "<eixo_team_role>\nlead\n</eixo_team_role>";

function writeSkill(skillsDir: string, description: string): string {
  const path = NodePath.join(skillsDir, NAME, "SKILL.md");
  NodeFS.mkdirSync(NodePath.dirname(path), { recursive: true });
  NodeFS.writeFileSync(path, `---\nname: ${NAME}\ndescription: ${description}\n---\n\n# Body\n`);
  return path;
}

async function setup(t: TestContext, session = {}, { shipped = true, kind = "fake" } = {}) {
  const harness = new FakeHarness(kind);
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const path = NodePath.join(fx.root, "skills", NAME, "SKILL.md");
  if (shipped) writeSkill(NodePath.join(fx.root, "skills"), "Shipped");
  const cwd = NodePath.join(fx.root, "project");
  NodeFS.mkdirSync(cwd);
  const open = async (extra = {}) =>
    (await fx.bridge.createSession({ driver: kind, cwd, mediaEnabled: false, ...session, ...extra })).sessionId;
  return { harness, fx, bridge: fx.bridge, cwd, path, open, sessionId: await open() };
}

/** The skill in the user's own folder, for one test. */
function writeUserSkill(t: TestContext): string {
  const dir = NodePath.join(process.env.HOME!, ".agents", "skills");
  t.after(() => NodeFS.rmSync(dir, { recursive: true, force: true }));
  return writeSkill(dir, "Mine");
}

const listed = (payload: { skills: ReadonlyArray<any> }) => payload.skills.filter((s) => s.name === NAME);

test("the skill is in the folder that the daemon looks in", () => {
  assert.ok(NodeFS.existsSync(NodePath.join(resolveTuiPaths().skillsDir, NAME, "SKILL.md")));
});

test("neither the rules nor the prompts speak of the skill", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t);
  await fx.turn(harness, sessionId, "one");
  assert.deepEqual(harness.prompts, ["one"]);
  assert.match(harness.rules[0]!, /ALWAYS launch `eixo`/u);
  assert.ok(!harness.rules[0]!.includes(NAME));
  assert.deepEqual(bridge.listRules({ sessionId }).rules.map((r) => r.id), ["show_media", "agent_spawning"]);
});

test("a team that starts or ends leaves the rules as they are", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, { instructions: ROLE });
  await fx.turn(harness, sessionId, "lead");
  assert.equal(harness.prompts[0], `${ROLE}\n\nlead`);
  assert.equal(stripT3PromptInstructions(harness.prompts[0]!), "lead");
  assert.match(harness.rules[0]!, /If you have a `delegate` tool, use that/u);

  await bridge.setClientTools({ sessionId });
  await fx.turn(harness, sessionId, "alone");
  assert.equal(harness.prompts[1], "alone");
  assert.equal(harness.rules[1], harness.rules[0]);
});

/** The folders that Claude is started with as plugins. */
async function claudePlugins(harness: FakeHarness, sessionId: string, extra = {}): Promise<ReadonlyArray<string>> {
  let args: ReadonlyArray<string> | null = null;
  const spawnClaudeCodeProcess = (spawn: { readonly args: ReadonlyArray<string> }) => {
    args = spawn.args;
    const pipes = { stdin: new NodeStream.PassThrough(), stdout: new NodeStream.PassThrough() };
    return Object.assign(new NodeEvents.EventEmitter(), { ...pipes, killed: false, exitCode: null, kill: () => true });
  };
  const options = { model: "m1", cwd: "/tmp", env: {}, pathToClaudeCodeExecutable: "/nowhere/claude", spawnClaudeCodeProcess };
  const open = Effect.gen(function* () {
    const runner: any = yield* ClaudeAgentSdkQueryRunner;
    yield* runner.open({ options, threadId: `thread:${sessionId}`, providerSessionId: "p", ...extra });
    yield* Effect.promise(() => until("Claude to start", () => args !== null));
  });
  await Effect.runPromise(Effect.scoped(open).pipe(Effect.provide(harness.services)) as Effect.Effect<void>);
  return args!.filter((arg) => arg.startsWith("--plugin-dir=")).map((arg) => arg.slice("--plugin-dir=".length));
}

test("Claude gets the skill as a plugin, but not in headless runs, helpers and when it is off", async (t) => {
  const { harness, fx, bridge, path, open, sessionId } = await setup(t, {}, { kind: "claudeAgent" });
  await fx.turn(harness, sessionId, "one");
  const plugin = NodePath.dirname(path);
  assert.deepEqual(await claudePlugins(harness, sessionId), [plugin]);
  assert.deepEqual(await claudePlugins(harness, sessionId, { untracked: true }), []);
  for (const extra of [{ headless: true }, { headless: true, parentSessionId: sessionId }, { inheritSkills: false }]) {
    assert.deepEqual(await claudePlugins(harness, await open(extra)), [], JSON.stringify(extra));
  }

  const [skill] = listed(await bridge.toggleSkill({ sessionId, name: NAME, enabled: false }));
  assert.equal(skill.disabled, true);
  assert.deepEqual(await claudePlugins(harness, sessionId), []);
  await bridge.toggleSkill({ sessionId, name: NAME, enabled: true });
  assert.deepEqual(await claudePlugins(harness, sessionId), [plugin]);
});

test("Pi is started with the skill", async (t) => {
  const { harness, fx, path, open, sessionId } = await setup(t, {}, { kind: "pi" });
  await fx.turn(harness, sessionId, "one");
  const parsed = resolvePiLaunchArgs(harness.launches.at(-1)!);
  assert.ok(parsed.ok);
  assert.deepEqual([parsed.args[0], ...parsed.args.slice(2)], ["--append-system-prompt", "--skill", NodePath.dirname(path)]);
  await fx.turn(harness, await open({ headless: true }), "print");
  assert.deepEqual(harness.launches.filter((args) => args?.includes("--skill")).length, 1);
});

/** An app-server that answers everything and writes down what it was asked. */
const FAKE_CODEX = `#!${process.execPath}
if (process.argv.at(-1).startsWith("--")) process.exit();
const fs = require("node:fs");
require("node:readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  fs.appendFileSync(__filename + ".log", JSON.stringify([method, params]) + "\\n");
  if (id === undefined) return;
  const answer = method.startsWith("skills/") ? { error: { code: -32601, message: "unknown" } } : { result: {} };
  process.stdout.write(JSON.stringify({ id, ...answer }) + "\\n");
});
`;

test("Codex is told once where the skill is, and works without if it does not know the request", async (t) => {
  const { harness, fx, sessionId } = await setup(t, {}, { kind: "codex" });
  await fx.turn(harness, sessionId, "one");
  const binary = NodePath.join(fx.root, "codex.cjs");
  NodeFS.writeFileSync(binary, FAKE_CODEX, { mode: 0o755 });
  const talk = Effect.gen(function* () {
    const factory: any = yield* CodexAppServerClientFactory;
    const client = yield* factory.open({
      instanceId: "codex",
      threadId: `thread:${sessionId}`,
      providerSessionId: "p",
      runtimePolicy: {},
      settings: { binaryPath: binary, launchArgs: "", homePath: "" },
      environment: process.env,
    });
    yield* client.raw.request("initialize", {});
    yield* client.notify("initialized", undefined);
    yield* client.raw.request("thread/start", {});
  });
  await Effect.runPromise(Effect.scoped(talk).pipe(Effect.provide(harness.services)) as Effect.Effect<void>);
  const log = NodeFS.readFileSync(`${binary}.log`, "utf8").trim().split("\n").map((line) => JSON.parse(line));
  assert.deepEqual(log.map(([method]) => method), ["initialize", "initialized", "skills/extraRoots/set", "thread/start"]);
  assert.deepEqual(log[2][1], { extraRoots: [NodePath.join(fx.root, "skills")] });
});

test("Antigravity gets a copy in its profile, which goes away again", async (t) => {
  const { fx, path } = await setup(t);
  const profile = NodePath.join(fx.root, "profile");
  const plugin = NodePath.join(profile, "config", "plugins", NAME);
  for (let i = 0; i < 2; i++) syncAntigravitySkill(profile, NodePath.dirname(path));
  assert.equal(JSON.parse(NodeFS.readFileSync(NodePath.join(plugin, "plugin.json"), "utf8")).name, NAME);
  const copy = NodePath.join(plugin, "skills", NAME, "SKILL.md");
  assert.equal(NodeFS.readFileSync(copy, "utf8"), NodeFS.readFileSync(path, "utf8"));
  syncAntigravitySkill(profile, null);
  assert.equal(NodeFS.existsSync(plugin), false);
});

test("OpenCode gets a config folder of its own with the skill and mirrors user config", async (t) => {
  const { harness, fx, path, sessionId } = await setup(t, {}, { kind: "opencode" });
  await fx.turn(harness, sessionId, "one");
  const directory = NodePath.join(fx.root, "runtime", "opencode");
  assert.deepEqual(harness.environments.at(-1), [{ name: "OPENCODE_CONFIG_DIR", value: directory, sensitive: false }]);
  assert.equal(NodeFS.realpathSync(NodePath.join(directory, "skills", NAME, "SKILL.md")), NodeFS.realpathSync(path));
  assert.equal(openCodeConfigDir(fx.root, null), null, "switched off");

  // OpenCode 2 replaces ~/.config/opencode when OPENCODE_CONFIG_DIR is set, so mirror user entries and merge skills.
  const userCfg = NodePath.join(fx.root, "user-opencode");
  NodeFS.mkdirSync(NodePath.join(userCfg, "skills", "mine"), { recursive: true });
  NodeFS.writeFileSync(NodePath.join(userCfg, "opencode.json"), '{"provider":{"local":{}}}\n');
  NodeFS.writeFileSync(NodePath.join(userCfg, "skills", "mine", "SKILL.md"), "# mine\n");
  const mirrored = openCodeConfigDir(NodePath.join(fx.root, "rt2"), NodePath.dirname(path), userCfg)!;
  assert.equal(NodeFS.readFileSync(NodePath.join(mirrored, "opencode.json"), "utf8"), '{"provider":{"local":{}}}\n');
  assert.equal(NodeFS.readFileSync(NodePath.join(mirrored, "skills", "mine", "SKILL.md"), "utf8"), "# mine\n");
  assert.equal(NodeFS.realpathSync(NodePath.join(mirrored, "skills", NAME, "SKILL.md")), NodeFS.realpathSync(path));
  assert.equal(NodeFS.existsSync(NodePath.join(userCfg, "skills", NAME)), false, "never writes into user config");
  NodeFS.unlinkSync(NodePath.join(userCfg, "opencode.json"));
  openCodeConfigDir(NodePath.join(fx.root, "rt2"), NodePath.dirname(path), userCfg);
  assert.equal(NodeFS.existsSync(NodePath.join(mirrored, "opencode.json")), false, "prunes stale links");
});

test("Cursor finds the skill in ~/.cursor/skills, at its real path, and nothing is written there", (t) => {
  const home = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-cursor-"));
  t.after(() => NodeFS.rmSync(home, { recursive: true, force: true }));
  const skill = NodePath.dirname(writeSkill(NodePath.join(home, "eixo", "skills"), "Shipped"));
  // As the SDK looks for skills, in a process of its own: it changes `node:fs/promises`.
  const scan = `
    import { join } from "node:path";
    import { installCursorSkill } from ${JSON.stringify(new URL("../src/customizeSkill.ts", import.meta.url).href)};
    installCursorSkill(process.argv[1] || null);
    const { readdir, realpath, readFile } = await import("node:fs/promises");
    const found = [];
    for (const folder of [".cursor/skills", ".claude/skills"].map((name) => join(process.env.HOME, name))) {
      try { await realpath(folder); } catch { continue; }
      for (const entry of await readdir(folder, { withFileTypes: true, encoding: "utf8" })) {
        if (!entry.isDirectory() || entry.name.startsWith(".")) continue;
        const file = join(folder, entry.name, "SKILL.md");
        found.push([file, (await readFile(file, "utf8")).length > 0]);
      }
    }
    console.log(JSON.stringify(found));`;
  const run = (directory: string) => {
    const options = { env: { ...process.env, HOME: home }, encoding: "utf8" } as const;
    return JSON.parse(NodeChildProcess.execFileSync(process.execPath, ["--input-type=module", "-e", scan, directory], options));
  };
  const shipped = [NodePath.join(skill, "SKILL.md"), true];

  assert.deepEqual(run(skill), [shipped], "without a folder of the user's");
  assert.equal(NodeFS.existsSync(NodePath.join(home, ".cursor")), false);
  const own = NodePath.join(home, ".cursor", "skills", "own", "SKILL.md");
  NodeFS.mkdirSync(NodePath.dirname(own), { recursive: true });
  NodeFS.writeFileSync(own, "mine");
  assert.deepEqual(run(skill), [[own, true], shipped]);
  assert.deepEqual(run(""), [[own, true]], "switched off");
  assert.deepEqual(NodeFS.readdirSync(NodePath.join(home, ".cursor", "skills")), ["own"]);
});

for (const kind of ["fake", "claudeAgent", "codex", "cursor", "antigravity", "opencode"]) {
  test(`/skill:${NAME} is offered and runs on ${kind}`, async (t) => {
    const { harness, fx, bridge, path, sessionId } = await setup(t, { headless: true }, { kind });
    const { items } = bridge.listSlash({ sessionId, query: "" });
    assert.equal(items.filter((item) => item.name === `skill:${NAME}`).length, 1);
    await fx.turn(harness, sessionId, `/skill:${NAME} move the mode`);
    assert.ok(harness.prompts[0]!.includes(`Read and follow the instructions at: ${path}`), harness.prompts[0]);
    assert.ok(harness.prompts[0]!.endsWith("move the mode"));
  });
}

test("the skill is listed as built in and cannot be deleted, moved or updated", async (t) => {
  const { bridge, path, sessionId } = await setup(t);
  const [skill, ...more] = listed(bridge.listSkills({ sessionId, skipRefresh: true }));
  assert.deepEqual(more, []);
  assert.equal(skill.scope, "builtin");
  assert.equal(skill.path, path);
  assert.deepEqual([skill.canDelete, skill.canDedup, skill.updateKind], [false, false, "none"]);
  assert.equal(skill.harnessScope, null, "no harness hides it as another one's");

  for (const id of [skill.id, NAME]) {
    assert.equal((await bridge.deleteSkill({ sessionId, id })).ok, false);
    assert.equal(bridge.dedupSkill({ sessionId, id }).ok, false);
    assert.equal(bridge.dedupSkill({ sessionId, id, targetScope: "global" }).ok, false);
    const updated = await bridge.updateSkill({ sessionId, id });
    assert.equal(updated.ok, false);
    assert.match(updated.message, /built in/u);
  }
  bridge.dedupAllSkills({ sessionId });
  assert.ok(NodeFS.lstatSync(path).isFile());
});

test("the user's own skill of that name wins", async (t) => {
  const { harness, fx, bridge, path, sessionId } = await setup(t);
  const own = writeUserSkill(t);
  const skills = listed(bridge.listSkills({ sessionId, skipRefresh: true }));
  assert.deepEqual(skills.map((s) => [s.scope, s.path]), [["global", own]]);
  const { items } = bridge.listSlash({ sessionId, query: "" });
  assert.deepEqual(items.filter((i) => i.name === `skill:${NAME}`).map((i) => i.description), ["Mine"]);

  await fx.turn(harness, sessionId, `/skill:${NAME}`);
  assert.ok(harness.prompts[0]!.includes(own) && !harness.prompts[0]!.includes(path), harness.prompts[0]);
});
