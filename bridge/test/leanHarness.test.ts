import { test } from "node:test";
import assert from "node:assert/strict";
import { leanLaunch, parseToolset } from "../src/leanHarness.ts";

const executor = { driverKind: "claudeAgent", toolset: "core", inheritSkills: false, inheritMcp: false } as const;

test("an executor on Claude starts with the core tools and without anyone's servers", () => {
  const launch = leanLaunch(executor)!;
  assert.equal(launch.args, "--tools=Bash,Read,WebSearch,WebFetch,Edit,Write --strict-mcp-config");
  const environment = Object.fromEntries(launch.environment.map((e) => [e.name, e.value]));
  assert.equal(environment.ENABLE_CLAUDEAI_MCP_SERVERS, "0");
  assert.equal(environment.CLAUDE_CODE_DISABLE_AUTO_MEMORY, "1");
});

test("one that only reads has no tools that edit", () => {
  assert.doesNotMatch(leanLaunch({ ...executor, toolset: "read" })!.args, /Edit|Write/);
});

test("skills and servers come back with the tools they need", () => {
  const launch = leanLaunch({ ...executor, inheritSkills: true, inheritMcp: true })!;
  assert.match(launch.args, /,Skill,ToolSearch$/);
  assert.ok(!launch.environment.some((e) => e.name === "ENABLE_CLAUDEAI_MCP_SERVERS"));
});

test("other sessions start as they are", () => {
  assert.equal(leanLaunch({ ...executor, toolset: "full" }), null);
  assert.equal(leanLaunch({ ...executor, driverKind: "codex" }), null);
  assert.equal(parseToolset("everything"), "full");
  assert.equal(parseToolset(undefined), "full");
});
