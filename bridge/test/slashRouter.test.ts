import assert from "node:assert/strict";
import test from "node:test";

import { harnessCommands, harnessCommandText, rankSlashCommands } from "../src/slashRouter.ts";

test("slashRouter ranks provider-native commands and skills without duplicating TUI builtins", () => {
  const ranked = rankSlashCommands(
    "m",
    [{ name: "mcp-debug", description: "Native debug" }],
    [{ name: "my-skill", description: "Custom skill" }],
    "codex",
  );
  assert.equal(ranked[0]?.name, "mcp-debug");
  assert.ok(ranked.some((r) => r.name === "skill:my-skill"));
});

test("a command of the harness is told from a prompt that looks like one", () => {
  const listed = [{ name: "context" }, { name: "codex:review" }];
  const cases: Array<[string, string | null]> = [
    ["//context", "/context"],
    ["  //codex:review --wait ", "/codex:review --wait"],
    ["  //codex:review --wait\nand more ", null],
    ["//context\nconst x = 1;", null],
    ["//clear\nfoo()", null],
    ["/context", "/context"],
    // The harness may know more than it lists.
    ["//doctor now", "/doctor now"],
    ["/doctor now", null],
    ["// a comment", null],
    ["//usr/bin/env node", null],
    ["//go:build linux\npackage main", null],
    ["/tmp is full", null],
    ["see //context", null],
    ["//", null],
  ];
  for (const [text, sent] of cases) assert.equal(harnessCommandText(text, listed), sent, text);
});

test("commands keep what they take, and Codex does not offer the one that the upstream server runs", () => {
  const commands = [{ name: "goal", input: { hint: "Objective" } }, { name: "feedback" }];
  const names = (driver: string) => harnessCommands(driver, commands).map((c) => c.name);
  assert.deepEqual(names("codex"), ["goal"]);
  assert.deepEqual(names("claudeAgent"), ["goal", "feedback"]);
  assert.equal(rankSlashCommands("", commands, [], "codex")[0]?.hint, "Objective");
});

test("only commands that are of use here are offered, and no skills", () => {
  const commands = [
    { name: "code-review", description: "Review the current diff" },
    { name: "codex:review", description: "Run a Codex review" },
    { name: "caveman", description: "Talk like a caveman" },
    { name: "pdf", description: "Use this skill for PDF files" },
    { name: "claude-hud:hud", description: "Set up the HUD" },
    { name: "agents", description: "(removed) Ask Claude to manage subagents" },
    { name: "extra-usage", description: "Renamed to /usage-credits" },
    { name: "__remote-workflow", description: "Run the workflow script" },
    { name: "dataviz", description: "Use this skill for charts" },
  ];
  const skills = ["caveman", "anthropic-skills:pdf", "claude-hud:hud", "other:review"].map((name) => ({ name }));
  const items = rankSlashCommands("", commands, skills, "claude");
  assert.deepEqual(items.filter((item) => item.offered).map((item) => item.name), ["code-review", "codex:review"]);
  assert.equal(items.length, commands.length + skills.length, "the rest stays known");
  const elsewhere = rankSlashCommands("", [{ name: "dataviz" }], [], "codex");
  assert.equal(elsewhere[0]?.offered, true, "what is left out goes by harness");
});
