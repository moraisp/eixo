import assert from "node:assert/strict";
import test from "node:test";

import { fitHandoff, handoffLimit, promptHandoffLimit, splitConversation } from "../src/handoff.ts";

const turn = (n: number, reply = `reply ${n}`, output = "") =>
  `## Turn ${n}\n\nUser: ask ${n}\n\n[Ran make ${n}]\n${output ? `<output>\n${output}\n</output>\n` : ""}\nAssistant: ${reply}\n\n`;
const turns = (count: number, reply?: string, output?: string) =>
  Array.from({ length: count }, (_, i) => turn(i + 1, reply, output)).join("");
const never = async (): Promise<string> => assert.fail("nothing to summarize");

test("a conversation that fits goes out unchanged", async () => {
  const all = turns(40, undefined, "ok");
  assert.deepEqual(await fitHandoff(all, Buffer.byteLength(all), never), { text: all, loss: null });
});

test("older turns lose their tool output first, and nobody has to summarize them", async () => {
  const all = turns(20, undefined, "x".repeat(400));
  const { text, loss } = await fitHandoff(all, 6_000, never);
  assert.equal(loss, "outputs");
  assert.ok(Buffer.byteLength(text) <= 6_000);
  for (let n = 1; n <= 20; n++) assert.ok(text.includes(`ask ${n}\n`) && text.includes(`reply ${n}\n`), `turn ${n}`);
  assert.ok(text.includes("[Ran make 1]\n\nAssistant"), "the command stays");
  assert.ok(text.endsWith(turn(20, undefined, "x".repeat(400))), "the latest turn is whole");
});

test("what still does not fit is summarized part by part, and the latest turns stay as they are", async () => {
  const all = turns(60, "y".repeat(300));
  const parts: Array<string> = [];
  const { text, loss } = await fitHandoff(all, 6_000, async (part, before) => {
    parts.push(part);
    return `${before}<${parts.length}>`;
  });
  assert.equal(loss, "summary");
  assert.ok(parts.length > 1);
  assert.ok(text.includes("<1><2>"), "each summary builds on the one before");
  assert.ok(text.endsWith(turn(60, "y".repeat(300))));
  assert.ok(Buffer.byteLength(text) <= 6_000);
  const recent = text.slice(text.indexOf("## Turn"));
  assert.equal(parts.join("") + recent, all, "every turn is in a part or kept");
});

test("a summary that fails is an error, not a gap", async () => {
  await assert.rejects(
    fitHandoff(turns(60, "y".repeat(300)), 6_000, async () => {
      throw new Error("overloaded");
    }),
    /overloaded/,
  );
});

test("parts keep every character, also without lines and in other scripts", () => {
  for (const text of ["a".repeat(1_000), "日本語".repeat(300), "😀".repeat(200), turns(30)]) {
    const parts = splitConversation(text, 250);
    assert.equal(parts.join(""), text);
    for (const part of parts) assert.ok(Buffer.byteLength(part) <= 250 && part.isWellFormed());
  }
});

test("the limit leaves room to work, and takes a quarter of a small context", () => {
  assert.equal(handoffLimit(140_000), 300_000);
  assert.equal(handoffLimit(20_000), 15_000);
});

test("fitHandoff clamps half when maxBytes is very small without hanging", async () => {
  const all = turns(10, "y".repeat(60));
  let calls = 0;
  const res = await fitHandoff(all, 120, async () => {
    calls += 1;
    return "short";
  });
  assert.equal(res.loss, "summary");
  assert.ok(calls >= 1);
});

test("a harness that cuts long prompts gets a handoff that leaves room for the rest of the prompt", () => {
  const alone = promptHandoffLimit("antigravity", []);
  assert.ok(alone > 150_000 && alone < 192_000);
  assert.equal(promptHandoffLimit("antigravity", ["é".repeat(5_000), null]), alone - 10_000);
  assert.ok(promptHandoffLimit("antigravity", ["x".repeat(500_000)]) > 0);
  for (const driver of ["claudeAgent", "codex", "cursor"]) assert.equal(promptHandoffLimit(driver, ["x"]), Infinity);
});
