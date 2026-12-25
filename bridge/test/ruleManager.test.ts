import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test, { type TestContext } from "node:test";

import { resolvePiLaunchArgs } from "../../vendor/t3code/packages/provider-pi/src/server/mcpInjection.ts";
import {
  RuleManager,
  type RuleSession,
  codexRuleEntries,
  parseRuleFile,
  piRulesArgs,
  ruleChannel,
  rulesMaxBytes,
} from "../src/ruleManager.ts";
import { mergeMcpServers, resolveDisabledSkills } from "../src/skillsMcpBridge.ts";

const BUILT_IN = ["show_media", "agent_spawning"];
const LIMIT = 4_000;

function setup(t: TestContext) {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo rules "));
  t.after(() => NodeFS.rmSync(dir, { recursive: true, force: true }));
  const write = (name: string, text: string) => {
    NodeFS.mkdirSync(NodePath.join(dir, "rules"), { recursive: true });
    NodeFS.writeFileSync(NodePath.join(dir, "rules", name), text);
  };
  const rules = new RuleManager(dir);
  const row = (id: string, about: RuleSession = session()) => rules.list(about, null).rules.find((r) => r.id === id);
  return { dir, write, rules, row };
}

const session = (over: Partial<RuleSession> = {}): RuleSession => ({
  driver: "claudeAgent",
  kind: "interactive",
  mediaEnabled: true,
  ...over,
});

/** A code block of the skill that tells agents how to write these files. */
const example = (kind: string, at: number): string =>
  NodeFS.readFileSync(new URL("../../skills/customize-eixo/rules-and-skills.md", import.meta.url), "utf8")
    .split(`\`\`\`${kind}\n`)[at + 1]!.split("```")[0]!;

test("the examples of the skill are right: a rule, switches of skills, MCP servers", (t) => {
  const { dir, write, row } = setup(t);
  write("language.md", example("markdown", 0));
  assert.deepEqual([row("language")?.state, row("language")?.harnesses], ["on", ["claudeAgent", "codex"]]);

  NodeFS.writeFileSync(NodePath.join(dir, "skills.json"), example("json", 0));
  assert.deepEqual(resolveDisabledSkills(dir, "/home/you/project"), ["deploy", "docx"]);
  assert.deepEqual(resolveDisabledSkills(dir, "/elsewhere"), ["docx"]);

  NodeFS.writeFileSync(NodePath.join(dir, "mcp.json"), example("json", 1));
  const transport = { type: "stdio", command: "npx", args: [] } as const;
  const agentServers = [{ name: "one-of-claude", transport, sources: [{ agent: "claude" }] }];
  const servers = mergeMcpServers({ configDir: dir, agentServers, sessionOverrides: new Map() });
  assert.deepEqual(servers.map((s) => [s.name, s.transport.type, s.enabled, s.deferred]), [
    ["docs", "stdio", true, false],
    ["one-of-claude", "stdio", false, false],
    ["tickets", "http", true, true],
  ]);
});

const ids = (rules: ReadonlyArray<{ readonly id: string }>) => rules.map((rule) => rule.id);

test("a rule file: all keys, none, comments and quotes", () => {
  const defaults = { description: null, harnesses: null, sessions: ["interactive", "executors"], order: 100 };
  assert.deepEqual(parseRuleFile("Use pnpm.\r\n\r\nAlways.\n"), { ...defaults, text: "Use pnpm.\n\nAlways." });
  assert.deepEqual(parseRuleFile("---\n---\nText"), { ...defaults, text: "Text" });
  const head = [
    'description: "Package manager: #1" # shown in /rules',
    "harnesses: claude, agy   # or all",
    "",
    "# a comment",
    "sessions: [print, interactive]",
    "order: -5",
  ];
  assert.deepEqual(parseRuleFile(`\uFEFF---\n${head.join("\n")}\n---\n\nText\n\n---\nmore\n`), {
    description: "Package manager: #1",
    harnesses: ["claudeAgent", "antigravity"],
    sessions: ["interactive", "print"],
    order: -5,
    text: "Text\n\n---\nmore",
  });
  assert.equal(parseRuleFile("---\nharnesses: all # or a list\n---\nText").harnesses, null);
});

test("aliases of harnesses", () => {
  const read = (value: string) => parseRuleFile(`---\nharnesses: ${value}\n---\nText`).harnesses;
  assert.deepEqual(read("claude, claude-code claudeAgent"), ["claudeAgent"]);
  assert.deepEqual(read("codex, agy, cursor, opencode, pi"), ["codex", "antigravity", "cursor", "opencode", "pi"]);
});

test("lists written as YAML does", () => {
  const rule = parseRuleFile(`---\nharnesses: ["claude", 'codex']\nsessions: ["print"]\n---\nx`);
  assert.deepEqual([rule.harnesses, rule.sessions], [["claudeAgent", "codex"], ["print"]]);
});

test("a mistake in a file is an error of that rule and nothing else", (t) => {
  const { write, rules } = setup(t);
  const bad: Record<string, [string, RegExp]> = {
    "typo.md": ["---\nharnesses: cluade\n---\nx", /Unknown harness `cluade`/],
    "key.md": ["---\nharness: claude\n---\nx", /Unknown key `harness`/],
    "session.md": ["---\nsessions: all\n---\nx", /Unknown kind of session `all`/],
    "order.md": ["---\norder: first\n---\nx", /whole number/],
    "list.md": ["---\nharnesses:\n  - claude\n---\nx", /names none/],
    "twice.md": ["---\norder: 1\norder: 2\n---\nx", /twice/],
    "open.md": ["---\norder: 1\nx", /no closing/],
    "empty.md": ["---\norder: 1\n---\n\n", /no text/],
    "tag.md": ["a </eixo_rules> b", /must not contain/],
    "Bad Name.md": ["x", /name may have only/],
    "show_media.md": ["x", /built-in/],
    [`${"a".repeat(65)}.md`]: ["x", /64 characters/],
  };
  for (const [name, [text]] of Object.entries(bad)) write(name, text);
  write("good.md", "Fine.");
  write("notes.txt", "not a rule");
  write(".#good.md", "an editor's file");
  NodeFS.mkdirSync(NodePath.join(rules.rulesDir, "folder.md"));

  const { rules: listed } = rules.list(session(), null);
  assert.equal(listed.length, Object.keys(bad).length + 2 + BUILT_IN.length);
  for (const [name, [, reason]] of Object.entries(bad)) {
    const rule = listed.find((r) => !r.builtIn && r.id === name.slice(0, -3))!;
    assert.equal(rule.state, "error", name);
    assert.match(rule.reason!, reason);
  }
  assert.match(listed.find((r) => r.id === "folder")!.reason!, /not a file/);
  const taken = rules.take(session());
  assert.deepEqual(ids(taken.applied), [...BUILT_IN, "good"]);
  assert.equal(taken.skipped.length, Object.keys(bad).length + 1);
  assert.deepEqual(ids(rules.noteChanges()), ["good"], "a broken one counts as new once it goes out");
});

test("each kind of session gets the rules made for it", (t) => {
  const { write, rules } = setup(t);
  write("both.md", "x");
  write("print.md", "---\nsessions: print\n---\nx");
  write("codex.md", "---\nharnesses: codex\n---\nx");
  const got = (over: Partial<RuleSession>) => ids(rules.take(session(over)).applied);
  assert.deepEqual(got({}), [...BUILT_IN, "both"]);
  assert.deepEqual(got({ kind: "executors" }), ["both"]);
  assert.deepEqual(got({ kind: "print" }), ["print"]);
  assert.deepEqual(got({ driver: "codex", kind: "executors" }), ["both", "codex"]);
  assert.deepEqual(got({ mediaEnabled: false }), ["agent_spawning", "both"]);
  const { rules: listed } = rules.list(session({ kind: "executors" }), null);
  assert.deepEqual(
    listed.filter((r) => !r.builtIn).map((r) => [r.id, r.state]),
    [["both", "on"], ["codex", "other_harness"], ["print", "other_session"]],
  );
});

test("the block, in order, with the built-in texts of docs/rules.md", (t) => {
  const { write, rules } = setup(t);
  write("b.md", "Second.");
  write("a.md", "First.");
  write("early.md", "---\norder: 5\n---\nEarly.");
  const taken = rules.take(session());
  assert.deepEqual(ids(taken.applied), ["early", ...BUILT_IN, "a", "b"]);
  assert.match(taken.block!, /^<eixo_rules>\nStanding instructions from the user .* comes first\.\n\n## early\nEarly\.\n\n## show_media\n/u);
  assert.ok(taken.block!.endsWith("\n\n## a\nFirst.\n\n## b\nSecond.\n</eixo_rules>"));
  assert.equal(taken.bytes, Buffer.byteLength(taken.block!));

  const doc = NodeFS.readFileSync(NodePath.resolve(import.meta.dirname, "../../docs/rules.md"), "utf8");
  const quoted = doc.split("\n").filter((line) => line.startsWith("> ")).map((line) => line.slice(2));
  const texts = taken.applied.filter((r) => r.builtIn).flatMap((r) => r.text.split("\n"));
  assert.deepEqual(texts, quoted);
});

test("without rules there is no block", (t) => {
  const { rules } = setup(t);
  assert.deepEqual(rules.take(session({ kind: "executors" })), { block: null, bytes: 0, applied: [], skipped: [] });
});

test("a rule that does not fit is left out whole, and smaller ones after it still go", (t) => {
  const { dir, write, rules, row } = setup(t);
  NodeFS.writeFileSync(NodePath.join(dir, "settings.json"), JSON.stringify({ rules_max_bytes: 2_500 }));
  write("a_large.md", "é".repeat(1_100));
  write("b_small.md", "Small.");
  const executor = session({ kind: "executors" });
  assert.deepEqual(ids(rules.take(executor).applied), ["a_large", "b_small"]);

  const taken = rules.take(session());
  assert.deepEqual(ids(taken.applied), [...BUILT_IN, "b_small"]);
  assert.deepEqual(taken.skipped, [{ id: "a_large", reason: "It does not fit into the 2500 bytes for rules." }]);
  assert.ok(taken.bytes <= 2_500);
  assert.equal(row("a_large")!.state, "over_budget");
  assert.equal(row("a_large")!.reason, null);
});

test("the limit is kept within its bounds", (t) => {
  const { dir } = setup(t);
  const max = (value: unknown) => {
    NodeFS.writeFileSync(NodePath.join(dir, "settings.json"), JSON.stringify({ rules_max_bytes: value }));
    return rulesMaxBytes(dir);
  };
  assert.deepEqual([max(undefined), max("9"), max(1), max(5_000), max(1e9)], [12_000, 12_000, 2_048, 5_000, 32_000]);
});

test("on and off is in rules.json, and what else is there stays", (t) => {
  const { dir, write, rules, row } = setup(t);
  const file = NodePath.join(dir, "rules.json");
  const saved = () => JSON.parse(NodeFS.readFileSync(file, "utf8"));
  write("mine.md", "x");
  write("broken.md", "---\nx: y\n---\nx");
  rules.noteChanges();
  const { seen } = saved();
  for (const id of ["show_media", "mine", "broken"]) rules.toggle(id, false);
  assert.deepEqual(saved(), { seen, off: ["broken", "mine", "show_media"] });
  assert.deepEqual([row("mine")!.enabled, row("mine")!.state, row("broken")!.state], [false, "off", "off"]);
  assert.deepEqual(rules.take(session()).skipped, [], "what the user switched off is not reported");
  assert.deepEqual(ids(rules.take(session()).applied), ["agent_spawning"]);

  write("show_media.md", "Mine instead.");
  const both = rules.list(session(), null).rules.filter((r) => r.id === "show_media");
  assert.deepEqual(both.map((r) => [r.builtIn, r.state]), [[true, "off"], [false, "error"]]);

  rules.toggle("mine", true);
  assert.equal(row("mine")!.state, "on");
  assert.throws(() => rules.toggle("nobody", false), /no rule named 'nobody'/);

  NodeFS.writeFileSync(file, "{ broken");
  assert.throws(() => rules.toggle("mine", false), /not valid JSON/);
  assert.ok(rules.take(session()).block, "it does not keep a session from its rules");
  assert.match(rules.stateProblem()!, /every rule is on/);
  assert.deepEqual(rules.noteChanges(), [], "nobody can tell which files are new");
  assert.equal(NodeFS.readFileSync(file, "utf8"), "{ broken", "the user's file is not overwritten");
});

test("new and changed files are told once", (t) => {
  const { write, rules } = setup(t);
  assert.deepEqual(rules.noteChanges(), []);
  write("a.md", "one");
  write("b.md", "one");
  assert.deepEqual(rules.noteChanges(), [{ id: "a", isNew: true }, { id: "b", isNew: true }]);
  assert.deepEqual(rules.noteChanges(), []);
  write("a.md", "two");
  assert.deepEqual(rules.noteChanges(), [{ id: "a", isNew: false }]);
  NodeFS.rmSync(NodePath.join(rules.rulesDir, "b.md"));
  assert.deepEqual(rules.noteChanges(), []);
  write("b.md", "one");
  assert.deepEqual(rules.noteChanges(), [{ id: "b", isNew: true }]);
});

test("the list tells what a session has from what a new one would get", (t) => {
  const { write, rules } = setup(t);
  for (const id of ["gone", "edited", "switched", "same"]) write(`${id}.md`, "one");
  const about = session({ kind: "executors", driver: "codex" });
  const taken = rules.take(about);
  NodeFS.rmSync(NodePath.join(rules.rulesDir, "gone.md"));
  write("edited.md", "two");
  write("added.md", "one");
  rules.toggle("switched", false);

  const list = rules.list(about, taken);
  assert.deepEqual([list.driver, list.channel, list.taken, list.usedBytes], ["codex", "developer_context", true, taken.bytes]);
  const rows = list.rules.filter((r) => !r.builtIn);
  assert.deepEqual(
    rows.map((r) => [r.id, r.state, r.inSession, r.pending, r.enabled]),
    [
      ["added", "on", false, true, true],
      ["edited", "on", true, true, true],
      ["same", "on", true, false, true],
      ["switched", "off", true, true, false],
      ["gone", "off", true, true, false],
    ],
  );
  assert.equal(rows.at(-1)!.path, null);
  assert.ok(rules.list(about, null).rules.every((r) => !r.pending && !r.inSession), "nothing is taken yet");
  const nobody = rules.list(session({ driver: null }), null);
  assert.deepEqual([nobody.driver, nobody.channel], [null, null]);
});

test("the channels", () => {
  const drivers = ["claudeAgent", "antigravity", "pi", "codex", "opencode", "cursor", "acpRegistry"];
  assert.deepEqual(drivers.map(ruleChannel), [
    "system_prompt", "system_prompt", "system_prompt", "developer_context", "session_instructions", "prompt", "prompt",
  ]);
});

test("entries for Codex: whole rules together, long ones cut at line breaks, all in order", () => {
  const values = (rules: Array<{ id: string; text: string }>) => {
    const entries = codexRuleEntries(rules, LIMIT);
    assert.deepEqual(Object.keys(entries), Object.keys(entries).toSorted(), "Codex sorts them by key");
    for (const { kind, value } of Object.values(entries)) {
      assert.equal(kind, "application");
      assert.ok(Buffer.byteLength(value) <= LIMIT);
    }
    return Object.values(entries).map((entry) => entry.value);
  };
  assert.deepEqual(codexRuleEntries([], LIMIT), {});
  const [small, ...rest] = values([{ id: "a", text: "one" }, { id: "b", text: "two" }]);
  assert.deepEqual(rest, []);
  assert.ok(small!.startsWith("Standing instructions") && small!.endsWith("\n\n## a\none\n\n## b\ntwo"));

  const line = `${"ä".repeat(60)}\n`;
  const text = `${line.repeat(400)}end`;
  const cut = values([{ id: "first", text: "x" }, { id: "long", text }, { id: "last", text: "y" }]);
  assert.ok(cut.length > 9, "more than nine");
  assert.equal(Object.keys(codexRuleEntries([{ id: "long", text }], LIMIT))[9], "eixo_rules_10");
  assert.ok(cut[0]!.endsWith("## first\nx"));
  assert.ok(cut.slice(1, -1).every((value) => value.endsWith("\n")), "cut at line breaks only");
  assert.equal(cut.slice(1).join(""), `## long\n${text}\n\n## last\ny`);

  const single = `a${"😀".repeat(3_000)}`;
  assert.equal(values([{ id: "x", text: single }]).slice(1).join(""), `## x\n${single}`, "no character is torn apart");
});

test("Pi gets the block as a file, also from a folder with spaces and quotes", (t) => {
  const { dir } = setup(t);
  const folder = NodePath.join(dir, 'a "b" $c');
  const args = piRulesArgs(folder, "block");
  const parsed = resolvePiLaunchArgs(args);
  assert.ok(parsed.ok);
  const [option, file, ...more] = parsed.args;
  assert.deepEqual([option, more], ["--append-system-prompt", []]);
  assert.equal(NodeFS.readFileSync(file!, "utf8"), "block");
  assert.equal(NodePath.dirname(file!), folder);
  assert.equal(piRulesArgs(folder, "block"), args);
  assert.notEqual(piRulesArgs(folder, "other"), args);
});
