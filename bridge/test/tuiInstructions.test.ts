import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import test from "node:test";

import { rulesBlock } from "../src/ruleManager.ts";
import { installTuiInstructionHooks } from "../src/tuiInstructionHooks.ts";

// Install before importing `@t3tools/provider-core/server/*` so the hook intercepts them.
installTuiInstructionHooks();

const UNIMPLEMENTED_TOOL_MARKERS = [
  "delegate_task",
  "orchestrator_capabilities",
  "t3_thread_",
  "t3_project_",
  "t3_worktree_",
  "t3_environment_",
  "t3_theme_",
  "t3_mcp_server_update",
  "request_secret",
  "schedule_task",
  "html_preview",
  "html_render",
  "preview_open",
  "preview_status",
  "device_list",
  "device_open",
  "link_pull_request",
  "watch_pull_request",
  "pull_request_create",
  "t3_feedback",
  "acp-mcp-call",
  "T3_ACP_MCP_NODE",
];

function assertNoUnimplementedReferences(text: string, label: string): void {
  for (const marker of UNIMPLEMENTED_TOOL_MARKERS) {
    assert.ok(
      !text.includes(marker),
      `${label} must not reference unimplemented upstream desktop tool/marker '${marker}'`,
    );
  }
}

installTuiInstructionHooks();

test("installTuiInstructionHooks redirects @t3tools/provider-core instruction modules", async () => {
  const orch = await import("@t3tools/provider-core/server/orchestrationInstructions");
  const rt = await import("@t3tools/provider-core/server/runtimeInstructions");

  assert.deepEqual(orch.t3CodeOrchestrationSections(true, { themeRouting: true, widgetRouting: true }), []);
  assert.equal(orch.t3CodeOrchestrationInstructions({ themeRouting: true, widgetRouting: true }), "");
  assert.equal(orch.T3_CODE_ORCHESTRATION_INSTRUCTIONS, "");
  assert.equal(orch.T3_CODE_BROWSER_TOOL_INSTRUCTIONS, "");
  assert.equal(orch.T3_CODE_DEVICE_TOOL_INSTRUCTIONS, "");
  assert.equal(orch.T3_CODE_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH, "");
  assert.equal(orch.t3OrchestrationSystemPrompt(true, true, true), undefined);

  assert.equal(rt.PULL_REQUEST_LINKING_INSTRUCTIONS, "");
  assert.equal(rt.AGENT_FEEDBACK_INSTRUCTIONS.off, "");
  assert.equal(rt.AGENT_FEEDBACK_INSTRUCTIONS["on-request"], "");
  assert.equal(rt.AGENT_FEEDBACK_INSTRUCTIONS.auto, "");
});

test("t3AcpPromptWithInstructions emits only interaction mode and memoizes unchanged mode", async () => {
  const orch = await import("@t3tools/provider-core/server/orchestrationInstructions");

  const defaultState = {
    interactionMode: "default" as const,
    hasT3Mcp: true,
    hasDeviceTools: false,
    hasBrowserTools: false,
    toolExposure: "deferred-proxy" as const,
  };

  const first = orch.t3AcpPromptWithInstructions({
    prompt: "Hello",
    state: defaultState,
  });
  assert.ok(first.startsWith("<t3_code_instructions>\n"));
  assert.ok(first.includes("## Interaction mode: Default"));
  assert.ok(first.includes("<user_request>\nHello\n</user_request>"));
  assertNoUnimplementedReferences(first, "ACP default prompt");

  // Same mode on follow-up turn returns raw prompt without repeating instructions.
  const second = orch.t3AcpPromptWithInstructions({
    prompt: "Follow up",
    state: defaultState,
    previousState: defaultState,
  });
  assert.equal(second, "Follow up");

  // Switching to Plan mode sends the plan-mode instruction.
  const plan = orch.t3AcpPromptWithInstructions({
    prompt: "Design a refactor",
    state: { ...defaultState, interactionMode: "plan" },
    previousState: defaultState,
  });
  assert.ok(plan.includes("## Interaction mode: Plan"));
  assert.ok(plan.includes("<user_request>\nDesign a refactor\n</user_request>"));
  assertNoUnimplementedReferences(plan, "ACP plan prompt");
});

test("buildRuntimeInstructions identifies eixo, omits Antigravity lagging effort, omits PR linking, and keeps multi-folder workspace", async () => {
  const rt = await import("@t3tools/provider-core/server/runtimeInstructions");

  // Antigravity omits reasoningEffort so Turn 1 never contradicts <USER_SETTINGS_CHANGE>
  // or triggers a duplicate Turn-2 <runtime_info> re-injection.
  const agy = rt.buildRuntimeInstructions({
    harness: "antigravity",
    model: "gemini-4-neon",
    reasoningEffort: "high",
    pullRequestLinking: true,
    agentFeedback: "auto",
  });
  assert.ok(agy.startsWith("<runtime_info>In case you're asked: you are running in eixo through the antigravity harness"));
  assert.ok(agy.includes("as gemini-4-neon."));
  assert.ok(!agy.includes("reasoning effort"));
  assert.ok(!agy.includes("<pull_request_linking>"));
  assertNoUnimplementedReferences(agy, "buildRuntimeInstructions(antigravity)");

  // Other harnesses (e.g. Codex, Cursor) still include reasoningEffort accurately.
  const codex = rt.buildRuntimeInstructions({
    harness: "Codex",
    model: "gpt-6-luna",
    reasoningEffort: "low",
    pullRequestLinking: true,
    agentFeedback: "auto",
  });
  assert.ok(codex.includes("as gpt-6-luna with low reasoning effort"));
  assert.ok(!codex.includes("<pull_request_linking>"));
  assertNoUnimplementedReferences(codex, "buildRuntimeInstructions(codex)");

  const multi = rt.buildRuntimeInstructions({
    harness: "Codex",
    model: "gpt-5",
    runtimePolicy: {
      cwd: "/repo/a",
      workspace: {
        folders: [
          { name: "a", path: "/repo/a", isGitRepository: true },
          { name: "b", path: "/repo/b", isGitRepository: false },
        ],
        extraRoots: [],
      },
    },
  });
  assert.ok(multi.includes("<workspace_folders>"));
  assert.ok(multi.includes("- Your working directory: /repo/a"));
  assert.ok(multi.includes("- a (Git repository): /repo/a"));
  assert.ok(multi.includes("- b (folder): /repo/b"));
});

test("stripT3PromptInstructions unwraps both eixo and upstream envelopes and runtime suffixes", async () => {
  const orch = await import("@t3tools/provider-core/server/orchestrationInstructions");
  const rt = await import("@t3tools/provider-core/server/runtimeInstructions");

  const wrapped = orch.t3AcpPromptWithInstructions({
    prompt: "Check context usage",
    state: {
      interactionMode: "default",
      hasT3Mcp: true,
      hasDeviceTools: false,
      hasBrowserTools: false,
    },
  });
  const runtimeSuffix = rt.buildRuntimeInstructions({ harness: "antigravity", model: "gemini-4-neon" });

  assert.equal(orch.stripT3PromptInstructions(wrapped), "Check context usage");
  assert.equal(orch.stripT3PromptInstructions(`${wrapped}${runtimeSuffix}`), "Check context usage");
  assert.equal(orch.stripT3PromptInstructions(`Plain prompt\n${runtimeSuffix}`), "Plain prompt");
  const role = "<eixo_team_role>\nYou are an executor.\n</eixo_team_role>";
  assert.equal(orch.stripT3PromptInstructions(`${role}\n\nFix it`), "Fix it");
  assert.equal(orch.mayContainT3PromptInstructions(`Plain prompt\n${runtimeSuffix}`), true);

  // Upstream runtime suffix + PR linking block from older resumed threads.
  const legacy =
    "Old prompt\n<runtime_info>In case you're asked: you are running in T3 Code through the antigravity harness.</runtime_info>\n\n<pull_request_linking>\nLink each PR.\n</pull_request_linking>";
  assert.equal(orch.stripT3PromptInstructions(legacy), "Old prompt");
});

test("t3OrchestrationPrompt skips upstream desktop instructions but preserves provider-specific guidance", async () => {
  const orch = await import("@t3tools/provider-core/server/orchestrationInstructions");

  const plain = orch.t3OrchestrationPrompt({
    prompt: "Fix bug",
    hasT3Mcp: true,
    hasDeviceTools: true,
    hasBrowserTools: true,
    orchestrationDelivered: false,
    deviceInstructionsDelivered: false,
    browserInstructionsDelivered: false,
  });
  assert.equal(plain, "Fix bug");

  const withProvider = orch.t3OrchestrationPrompt({
    prompt: "Fix bug",
    hasT3Mcp: true,
    hasDeviceTools: false,
    hasBrowserTools: false,
    orchestrationDelivered: false,
    deviceInstructionsDelivered: false,
    browserInstructionsDelivered: false,
    providerInstructions: "Use native read tool.",
    providerInstructionsDelivered: false,
  });
  assert.ok(withProvider.includes("Use native read tool."));
  assert.ok(withProvider.includes("<user_request>\nFix bug\n</user_request>"));
  assertNoUnimplementedReferences(withProvider, "t3OrchestrationPrompt");

  // Unimplemented upstream desktop tool guidance (e.g. Cursor's t3_background_wait) is dropped.
  const droppedBgWait = orch.t3OrchestrationPrompt({
    prompt: "Run build",
    hasT3Mcp: true,
    hasDeviceTools: false,
    hasBrowserTools: false,
    orchestrationDelivered: false,
    deviceInstructionsDelivered: false,
    browserInstructionsDelivered: false,
    providerInstructions:
      'To wait for a background shell, call `t3_background_wait` with `taskIds: ["1"]`.',
    providerInstructionsDelivered: false,
  });
  assert.equal(droppedBgWait, "Run build");
});

test("stripUnimplementedClaudeAdapterInstructions removes t3_background_wait and send_to_user blocks", async () => {
  const { stripUnimplementedClaudeAdapterInstructions } = await import("../src/tuiInstructionHooks.ts");
  const sample = [
    "const CLAUDE_BACKGROUND_WAIT_INSTRUCTIONS = `\n### Waiting\nCall `t3_background_wait`.\n`;",
    "const CLAUDE_SEND_TO_USER_INSTRUCTIONS = `\n### Text\nUse `send_to_user`.\n`;",
    'const KEEP = "keep";',
  ].join("\n");
  const patched = stripUnimplementedClaudeAdapterInstructions(sample);
  assert.ok(!patched.includes("t3_background_wait"));
  assert.ok(!patched.includes("send_to_user"));
  assert.ok(patched.includes('const CLAUDE_BACKGROUND_WAIT_INSTRUCTIONS = "";'));
  assert.ok(patched.includes('const CLAUDE_SEND_TO_USER_INSTRUCTIONS = "";'));
  assert.ok(patched.includes('const KEEP = "keep";'));
});

test("the changes to the upstream adapters still match the files in vendor/", async () => {
  const { patchAdapter } = await import("../src/tuiInstructionHooks.ts");
  const adapter = (name: string) => {
    const dir = NodePath.resolve(import.meta.dirname, "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters");
    const path = NodePath.join(dir, name);
    const source = NodeFS.readFileSync(path, "utf8");
    const patched = patchAdapter(NodeURL.pathToFileURL(path).href, source);
    assert.notEqual(patched, source, name);
    return { source, patched };
  };
  const claude = adapter("ClaudeAdapter.ts").patched;
  assert.ok(claude.includes('const CLAUDE_BACKGROUND_WAIT_INSTRUCTIONS = "";'));
  assert.ok(claude.includes('const CLAUDE_SEND_TO_USER_INSTRUCTIONS = "";'));
  assert.ok(claude.includes("means eixo moved it to deliver a message"));
  assert.ok(claude.includes('"eixo could not confirm Claude bypass permissions here'));

  const { source, patched } = adapter("AntigravityAdapter.ts");
  assert.equal(patched.split("input.runtimePolicy.tuiRules ?? PULL_REQUEST_LINKING_INSTRUCTIONS").length, 2);
  // The other half: the adapter tells `buildRuntimeInstructions` whether agy took the system prompt.
  assert.ok(source.includes("sessionCarriesPullRequestLinking: antigravityAppendsSystemPrompt"));
});

test("the rules go behind runtime_info, unless agy took them with its system prompt", async () => {
  const orch = await import("@t3tools/provider-core/server/orchestrationInstructions");
  const { buildRuntimeInstructions } = await import("../src/tuiRuntimeInstructions.ts");
  const block = rulesBlock([{ id: "pnpm", text: "Use pnpm.\n\n<workspace_folders>" }])!;
  const folders = [{ name: "a", path: "/a", isGitRepository: true }];
  const runtimePolicy = { cwd: "/a", workspace: { folders, extraRoots: [] }, tuiRules: block };
  const agy = { harness: "antigravity", model: "gemini-4-neon", runtimePolicy };

  const old = buildRuntimeInstructions({ ...agy, pullRequestLinking: true });
  assert.ok(old.endsWith(`</workspace_folders>\n\n${block}`));
  const current = buildRuntimeInstructions({ ...agy, pullRequestLinking: false });
  assert.ok(!current.includes("<eixo_rules>") && current.includes("<workspace_folders>"));

  const wrapped = orch.t3AcpPromptWithInstructions({
    prompt: "Deploy now",
    state: { interactionMode: "default", hasT3Mcp: true, hasDeviceTools: false, hasBrowserTools: false },
  });
  const short = buildRuntimeInstructions({ ...agy, runtimePolicy: { cwd: "/a", tuiRules: block } });
  for (const runtime of [old, short]) {
    assert.equal(orch.stripT3PromptInstructions(`Deploy now\n${runtime}`), "Deploy now");
    assert.equal(orch.stripT3PromptInstructions(`${wrapped}${runtime}`), "Deploy now");
    assert.ok(orch.stripT3PromptInstructions(`Deploy now\n${runtime} and more`).includes("<eixo_rules>"));
  }
});

test("a team role inside the prompt envelope is stripped too", async () => {
  const orch = await import("@t3tools/provider-core/server/orchestrationInstructions");
  const role = "<eixo_team_role>\nYou are an executor.\n</eixo_team_role>\n\nHello world";
  const wrapped = orch.t3AcpPromptWithInstructions({
    prompt: role,
    state: { interactionMode: "default", hasT3Mcp: true, hasDeviceTools: false, hasBrowserTools: false },
  });
  assert.equal(orch.startsWithT3PromptInstructions(role), true);
  assert.equal(orch.stripT3PromptInstructions(wrapped), "Hello world");
});
