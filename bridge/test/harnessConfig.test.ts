import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import {
  applyCodexCompactionConfig,
  buildClaudeFlagSettings,
  claudeAutoCompactWindowTokens,
  codexAutoCompactTokenLimit,
  compactionModeForDriver,
  mergeClaudeNativeSettings,
  resolveOpenCodeBackgroundCompaction,
  rewriteCodexRequestParams,
  toServerIdleCompaction,
} from "../src/harnessConfig.ts";
import { mergeMcpServers } from "../src/skillsMcpBridge.ts";

test("compactionModeForDriver classifies native_background, prepared_fallback, and native_auto_only", () => {
  assert.equal(compactionModeForDriver("claudeAgent"), "native_background");
  assert.equal(compactionModeForDriver("claudeAgent", { hasPrepareCompaction: true }), "native_background");
  assert.equal(compactionModeForDriver("codex"), "native_background");
  assert.equal(compactionModeForDriver("opencode", { hasPrepareCompaction: false }), "native_background");
  assert.equal(compactionModeForDriver("opencode", { hasPrepareCompaction: true }), "prepared_fallback");
  assert.equal(compactionModeForDriver("pi"), "prepared_fallback");
  assert.equal(compactionModeForDriver("cursor"), "native_auto_only");
  assert.equal(compactionModeForDriver("antigravity"), "native_auto_only");
  assert.equal(compactionModeForDriver("acpRegistry"), "native_auto_only");
});

test("Claude native settings leave autoCompactWindow unset on Auto and proxy precompute/idle/usageLimit", () => {
  const flags = buildClaudeFlagSettings({
    backgroundCompactionEnabled: true,
    autoCompactPercent: null,
    contextWindow: 1_000_000,
    idleCompactionMode: "on_return",
    autoResumeOnUsageLimit: true,
  });
  assert.deepEqual(flags, {
    precomputeCompactionEnabled: true,
    idleCompaction: false,
    autoContinueAtUsageLimit: true,
  });
  assert.equal("autoCompactWindow" in flags, false);

  const merged = mergeClaudeNativeSettings({ useAutoModeDuringPlan: false }, {
    backgroundCompactionEnabled: false,
    autoCompactPercent: null,
    contextWindow: 1_000_000,
    idleCompactionMode: "before_cache_expires",
    autoResumeOnUsageLimit: false,
  });
  assert.equal(merged.useAutoModeDuringPlan, false);
  assert.equal(merged.precomputeCompactionEnabled, false);
  assert.equal(merged.idleCompaction, true);
  assert.equal(merged.autoContinueAtUsageLimit, false);
  assert.equal(merged.autoCompactWindow, undefined);
  assert.equal(merged.env, undefined);
});

test("Claude autoCompactWindow translates explicit target % and clamps to Claude's 100k..1M bounds", () => {
  // 60% of 200k = 120k target -> + 33k reserve = 153k window
  assert.equal(
    claudeAutoCompactWindowTokens({
      backgroundCompactionEnabled: true,
      autoCompactPercent: 60,
      contextWindow: 200_000,
      idleCompactionMode: "off",
      autoResumeOnUsageLimit: true,
    }),
    153_000,
  );
  // 20% of 200k = 40k target -> + 33k = 73k, clamped up to Claude's 100k minimum
  assert.equal(
    claudeAutoCompactWindowTokens({
      backgroundCompactionEnabled: true,
      autoCompactPercent: 20,
      contextWindow: 200_000,
      idleCompactionMode: "off",
      autoResumeOnUsageLimit: true,
    }),
    100_000,
  );
  // 95% of 1M = 950k target -> + 33k = 983k (<= 1M)
  const merged = mergeClaudeNativeSettings(
    { env: { EXISTING: "1" } },
    {
      backgroundCompactionEnabled: true,
      autoCompactPercent: 95,
      contextWindow: 1_000_000,
      idleCompactionMode: "off",
      autoResumeOnUsageLimit: true,
    },
  );
  assert.equal(merged.autoCompactWindow, 983_000);
  assert.deepEqual(merged.env, { EXISTING: "1", CLAUDE_CODE_AUTO_COMPACT_WINDOW: "983000" });
});

test("Codex compaction config proxies async_compaction and model_auto_compact_token_limit", () => {
  // Off explicitly sets features.async_compaction=false
  const off = applyCodexCompactionConfig(
    { "features.async_compaction": { enabled: true, model_async_compact_threshold_percent: 85 } },
    { backgroundCompactionEnabled: false, autoCompactPercent: null, contextWindow: 200_000 },
  );
  assert.equal(off["features.async_compaction"], false);
  assert.equal("model_auto_compact_token_limit" in off, false);

  // On + Auto keeps Codex's table and leaves model_auto_compact_token_limit unset
  const autoOn = applyCodexCompactionConfig(
    { "features.async_compaction": { enabled: true, model_async_compact_threshold_percent: 85 } },
    { backgroundCompactionEnabled: true, autoCompactPercent: null, contextWindow: 200_000 },
  );
  assert.deepEqual(autoOn["features.async_compaction"], {
    enabled: true,
    model_async_compact_threshold_percent: 85,
  });
  assert.equal("model_auto_compact_token_limit" in autoOn, false);

  // On + explicit 70% sets model_auto_compact_token_limit=140000 and scales async % to 63
  assert.equal(
    codexAutoCompactTokenLimit({
      backgroundCompactionEnabled: true,
      autoCompactPercent: 70,
      contextWindow: 200_000,
    }),
    140_000,
  );
  const custom = applyCodexCompactionConfig(
    { "features.async_compaction": { enabled: true, model_async_compact_threshold_percent: 85 } },
    { backgroundCompactionEnabled: true, autoCompactPercent: 70, contextWindow: 200_000 },
  );
  assert.equal(custom.model_auto_compact_token_limit, 140_000);
  assert.deepEqual(custom["features.async_compaction"], {
    enabled: true,
    model_async_compact_threshold_percent: 63,
  });

  // Explicitly constructs async_compaction table even when upstream config omitted it or Session 1 disabled it.
  const fromEmpty = applyCodexCompactionConfig(undefined, {
    backgroundCompactionEnabled: true,
    autoCompactPercent: 70,
    contextWindow: 200_000,
  });
  assert.deepEqual(fromEmpty["features.async_compaction"], {
    enabled: true,
    model_async_compact_threshold_percent: 63,
  });
  assert.equal(fromEmpty["suppress_unstable_features_warning"], true);
  assert.equal(fromEmpty.model_auto_compact_token_limit, 140_000);

  const fromFalseAuto = applyCodexCompactionConfig(
    { "features.async_compaction": false },
    { backgroundCompactionEnabled: true, autoCompactPercent: null, contextWindow: 200_000 },
  );
  assert.deepEqual(fromFalseAuto["features.async_compaction"], {
    enabled: true,
    model_async_compact_threshold_percent: 85,
  });

  // Idle compaction mode mapping to upstream ServerSettings.
  assert.equal(toServerIdleCompaction("off"), "off");
  assert.equal(toServerIdleCompaction("on_return"), "onReturn");
  assert.equal(toServerIdleCompaction("before_cache_expires"), "beforeCacheExpires");
});

test("rewriteCodexRequestParams skips openInput.threadId fallback on excludeTurns: true metadata calls", () => {
  const hooks = {
    getConfig: (threadId: string) =>
      threadId === "thread-s1"
        ? { backgroundCompactionEnabled: false, autoCompactPercent: 50, contextWindow: 200_000 }
        : null,
  };
  const metaCall = { threadId: "child-native-1", excludeTurns: true };
  assert.deepEqual(rewriteCodexRequestParams("thread/resume", metaCall, "thread-s1", hooks), metaCall);

  const realResume = { threadId: "native-1" };
  const rewritten = rewriteCodexRequestParams("thread/resume", realResume, "thread-s1", hooks) as Record<string, any>;
  assert.equal(rewritten.config["features.async_compaction"], false);
  assert.equal(rewritten.config.model_auto_compact_token_limit, 100_000);
});

test("resolveOpenCodeBackgroundCompaction defaults true and honors settings.json compaction.opencode", () => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-oc-cfg-"));
  try {
    assert.equal(resolveOpenCodeBackgroundCompaction(dir), true);
    NodeFS.writeFileSync(
      NodePath.join(dir, "settings.json"),
      JSON.stringify({ compaction: { opencode: { backgroundCompaction: false } } }),
    );
    assert.equal(resolveOpenCodeBackgroundCompaction(dir), false);
  } finally {
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
});

test("mergeMcpServers defaults deferred to false and preserves nativeDrivers", () => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-mcp-native-"));
  try {
    const servers = mergeMcpServers({
      configDir: dir,
      agentServers: [
        {
          name: "github",
          transport: { type: "stdio", command: "gh-mcp", args: [] },
          sources: [{ agent: "Claude", driver: "claudeAgent" }],
        },
      ],
      sessionOverrides: new Map(),
    });
    const gh = servers.find((s) => s.name === "github");
    assert.ok(gh);
    assert.equal(gh.enabled, true);
    assert.equal(gh.deferred, false, "native MCP servers must not be hijacked into deferred proxy by default");
    assert.deepEqual(gh.nativeDrivers, ["claudeAgent"]);
  } finally {
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
});
