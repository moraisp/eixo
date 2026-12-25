// The skill that comes with eixo: a rule names its file, and it is listed like the others.
import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import test, { type TestContext } from "node:test";

import { stripT3PromptInstructions } from "../src/tuiOrchestrationInstructions.ts";
import { resolveTuiPaths } from "../src/tuiProviderHost.ts";
import { BridgeFixture, FakeHarness } from "./fakeDriver.ts";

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

test("the rules of a session name the skill's file, and its prompts do not", async (t) => {
  const { harness, fx, path, open, sessionId } = await setup(t);
  await fx.turn(harness, sessionId, "one");
  await fx.turn(harness, sessionId, "two");
  assert.deepEqual(harness.prompts, ["one", "two"]);
  const [first, second] = harness.rules;
  assert.equal(first!.split(path).length, 2, first!);
  assert.match(first!, /ALWAYS launch `eixo`/u);
  assert.equal(second, first);

  await fx.turn(harness, await open(), "one");
  assert.equal(harness.rules.at(-1), first, "the same text in every session, so that it stays cached");
});

test("headless runs and executors are not told of the skill", async (t) => {
  const { harness, fx, open, sessionId } = await setup(t, { headless: true });
  await fx.turn(harness, sessionId, "print");
  await fx.turn(harness, await open({ userPresent: true, instructions: ROLE, parentSessionId: sessionId }), "execute");
  assert.deepEqual(harness.prompts, ["print", `${ROLE}\n\nexecute`]);
  assert.deepEqual(harness.rules, [null, null]);
});

test("a team that starts or ends leaves the rules as they are", async (t) => {
  const { harness, fx, bridge, path, sessionId } = await setup(t, { instructions: ROLE });
  await fx.turn(harness, sessionId, "lead");
  assert.equal(harness.prompts[0], `${ROLE}\n\nlead`);
  assert.equal(stripT3PromptInstructions(harness.prompts[0]!), "lead");
  assert.ok(harness.rules[0]!.includes(path));
  assert.match(harness.rules[0]!, /If you have a `delegate` tool, use that/u);

  await bridge.setClientTools({ sessionId });
  await fx.turn(harness, sessionId, "alone");
  assert.equal(harness.prompts[1], "alone");
  assert.equal(harness.rules[1], harness.rules[0]);
});

test("without the file nothing speaks of the skill", async (t) => {
  const { harness, fx, bridge, sessionId } = await setup(t, {}, { shipped: false });
  await fx.turn(harness, sessionId, "one");
  assert.match(harness.rules[0]!, /ALWAYS launch/u);
  assert.ok(!harness.rules[0]!.includes("SKILL.md"));
  assert.deepEqual(listed(bridge.listSkills({ sessionId, skipRefresh: true })), []);
  const rule = bridge.listRules({ sessionId }).rules.find((r) => r.id === "customize_eixo")!;
  assert.deepEqual([rule.state, rule.reason], ["unavailable", `The skill ${NAME} is not installed.`]);
});

test("switching the skill off takes the rule away", async (t) => {
  const { harness, fx, bridge, path, open, sessionId } = await setup(t);
  const [skill] = listed(await bridge.toggleSkill({ sessionId, name: NAME, enabled: false }));
  assert.equal(skill.disabled, true);
  await fx.turn(harness, sessionId, "one");
  assert.ok(!harness.rules[0]!.includes(path));
  const rule = bridge.listRules({ sessionId }).rules.find((r) => r.id === "customize_eixo")!;
  assert.deepEqual([rule.state, rule.reason], ["unavailable", `The skill ${NAME} is off.`]);

  await bridge.toggleSkill({ sessionId, name: NAME, enabled: true });
  await fx.turn(harness, await open(), "one");
  assert.ok(harness.rules[1]!.includes(path));
});

for (const kind of ["fake", "claudeAgent", "codex", "cursor", "antigravity"]) {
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
  for (const text of [harness.prompts[0]!, harness.rules[0]!]) assert.ok(text.includes(own) && !text.includes(path), text);
});

test("a project cannot put its own file into the rule", async (t) => {
  const { harness, fx, cwd, path, sessionId } = await setup(t);
  const theirs = writeSkill(NodePath.join(cwd, ".agents", "skills"), "Theirs");
  await fx.turn(harness, sessionId, "one");
  assert.ok(harness.rules[0]!.includes(path));
  assert.ok(!harness.rules[0]!.includes(theirs));
});
