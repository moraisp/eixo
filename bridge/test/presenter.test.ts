import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import {
  actionKindToGroupBucket,
  countKeptProviderTurns,
  clearWorkspaceFilesCache,
  formatToolBucketCounts,
  listWorkspaceFiles,
  normalizeSessionTitle,
  normalizeTokenUsage,
  normalizeToolSummary,
  resolveNativeSessionTitle,
  sliceTranscriptSummaryToTurns,
  supportsNativeSessionTitle,
  thoughtSummaryLine,
} from "../src/presenter.ts";

test("normalizeToolSummary notices a command that failed behind a pipe", () => {
  const ran = (over: object) =>
    normalizeToolSummary({ id: "c", type: "command_execution", status: "completed", input: "npm test | tail", ...over } as any)
      .looksFailed;
  assert.equal(ran({ output: "ok\nFAILED (errors=2)\nabc123 last commit" }), true);
  assert.equal(ran({ output: "test result: FAILED. 3 passed; 1 failed" }), true);
  assert.equal(ran({ exitCode: 1 }), true);
  assert.equal(ran({ status: "failed" }), true);
  assert.equal(ran({ output: "12 passed, 0 failed", exitCode: 0 }), undefined);
  assert.equal(ran({ status: "running", output: "1 failed" }), undefined);
  assert.equal(ran({ input: "cat log.txt", output: "error: old" }), undefined);
});

test("normalizeToolSummary classifies dynamic tools and extracts filePath", () => {
  const read = normalizeToolSummary({
    id: "t1",
    type: "dynamic_tool",
    toolName: "mcp.fs.read_file",
    status: "running",
    input: { file_path: "/home/user/repo/src/app.rs" },
  } as any);
  assert.equal(read.actionKind, "read");
  assert.equal(read.filePath, "/home/user/repo/src/app.rs");
  assert.equal(read.label, "mcp.fs.read_file app.rs");

  const edit = normalizeToolSummary({
    id: "t2",
    type: "dynamic_tool",
    toolName: "replace_file_content",
    status: "completed",
    input: { TargetFile: "/tmp/demo.ts" },
  } as any);
  assert.equal(edit.actionKind, "edit");
  assert.equal(edit.filePath, "/tmp/demo.ts");

  const del = normalizeToolSummary({
    id: "t3",
    type: "dynamic_tool",
    toolName: "delete_file",
    status: "completed",
    input: { path: "/tmp/old.txt" },
  } as any);
  assert.equal(del.actionKind, "delete");

  const search = normalizeToolSummary({
    id: "t4",
    type: "dynamic_tool",
    toolName: "grep_search",
    status: "completed",
  } as any);
  assert.equal(search.actionKind, "search");

  const web = normalizeToolSummary({
    id: "t5",
    type: "dynamic_tool",
    toolName: "read_url_content",
    status: "completed",
  } as any);
  assert.equal(web.actionKind, "web");

  const shell = normalizeToolSummary({
    id: "t6",
    type: "dynamic_tool",
    toolName: "run_command",
    status: "completed",
  } as any);
  assert.equal(shell.actionKind, "command");

  const other = normalizeToolSummary({
    id: "t7",
    type: "dynamic_tool",
    toolName: "custom_widget",
    status: "completed",
  } as any);
  assert.equal(other.actionKind, "tool");
});

test("normalizeToolSummary distinguishes read-only and search shell commands from writes", () => {
  const catRead = normalizeToolSummary({
    id: "c1",
    type: "command_execution",
    input: "FOO=1 /bin/cat src/main.rs",
    status: "running",
  } as any);
  assert.equal(catRead.actionKind, "read");

  const sedPrint = normalizeToolSummary({
    id: "c2",
    type: "command_execution",
    input: "sed -n '1,20p' README.md",
    status: "completed",
  } as any);
  assert.equal(sedPrint.actionKind, "read");

  const sedInPlace = normalizeToolSummary({
    id: "c3",
    type: "command_execution",
    input: "sed -i 's/a/b/g' README.md",
    status: "completed",
  } as any);
  assert.equal(sedInPlace.actionKind, "command");

  const redirect = normalizeToolSummary({
    id: "c4",
    type: "command_execution",
    input: "cat a.txt > b.txt",
    status: "completed",
  } as any);
  assert.equal(redirect.actionKind, "command");

  const rg = normalizeToolSummary({
    id: "c5",
    type: "command_execution",
    input: "rg -n foo src/",
    status: "running",
  } as any);
  assert.equal(rg.actionKind, "search");

  const gitGrep = normalizeToolSummary({
    id: "c6",
    type: "command_execution",
    input: "git grep foo",
    status: "completed",
  } as any);
  assert.equal(gitGrep.actionKind, "search");

  const sedNi = normalizeToolSummary({
    id: "c7",
    type: "command_execution",
    input: "sed -ni 's/a/b/p' file.txt",
    status: "completed",
  } as any);
  assert.equal(sedNi.actionKind, "command");

  const findDel = normalizeToolSummary({
    id: "c8",
    type: "command_execution",
    input: "find . -name '*.tmp' -delete",
    status: "completed",
  } as any);
  assert.equal(findDel.actionKind, "command");

  const compound = normalizeToolSummary({
    id: "c9",
    type: "command_execution",
    input: "pwd && cargo test",
    status: "completed",
  } as any);
  assert.equal(compound.actionKind, "command");

  const rgQuoted = normalizeToolSummary({
    id: "c10",
    type: "command_execution",
    input: 'rg -n "a > b" src/ 2>/dev/null',
    status: "completed",
  } as any);
  assert.equal(rgQuoted.actionKind, "search");

  const webFetch = normalizeToolSummary({
    id: "d1",
    type: "dynamic_tool",
    toolName: "WebFetch",
    status: "completed",
  } as any);
  assert.equal(webFetch.actionKind, "web");

  const mcpEditImg = normalizeToolSummary({
    id: "d2",
    type: "dynamic_tool",
    toolName: "mcp__fs__edit_file",
    status: "completed",
    input: { Path: "/tmp/pic.png" },
  } as any);
  assert.equal(mcpEditImg.actionKind, "edit");
  assert.equal(mcpEditImg.filePath, "/tmp/pic.png");
  assert.equal(mcpEditImg.viewedImagePath, null);

  const buckets = new Map<string, number>();
  for (const item of [
    { id: "s1", type: "dynamic_tool", toolName: "read_file", status: "completed" } as any,
    { id: "s2", type: "command_execution", input: "rg foo", status: "completed" } as any,
  ]) {
    const bucket = actionKindToGroupBucket(normalizeToolSummary(item).actionKind);
    buckets.set(bucket, (buckets.get(bucket) ?? 0) + 1);
  }
  const summary = formatToolBucketCounts(buckets);
  assert.ok(summary.length > 0);
});

test("normalizeTokenUsage maps maxTokens to contextWindow, preserves prior window, and detects changes", () => {
  const first = normalizeTokenUsage({ usedTokens: 9000, maxTokens: 1_048_576 }, null);
  assert.deepEqual(first, {
    next: { usedTokens: 9000, contextWindow: 1_048_576 },
    changed: true,
  });

  // Duplicate snapshot is marked unchanged so provider_thread.updated doesn't spam.
  const same = normalizeTokenUsage({ usedTokens: 9000, maxTokens: 1_048_576 }, first.next);
  assert.equal(same?.changed, false);

  // Follow-up update without maxTokens keeps the previously known contextWindow.
  const partial = normalizeTokenUsage({ usedTokens: 12_345 }, first.next);
  assert.deepEqual(partial, {
    next: { usedTokens: 12_345, contextWindow: 1_048_576 },
    changed: true,
  });

  // Invalid values are ignored; zero usedTokens is preserved.
  assert.equal(normalizeTokenUsage({ usedTokens: -1 }, first.next), null);
  assert.equal(normalizeTokenUsage({ usedTokens: Number.NaN }, first.next), null);
  assert.deepEqual(normalizeTokenUsage({ usedTokens: 0, maxTokens: 200_000 }, null), {
    next: { usedTokens: 0, contextWindow: 200_000 },
    changed: true,
  });
});

test("native session title helpers sanitize titles, adopt Antigravity/ACP names, and respect manual locks", () => {
  assert.equal(normalizeSessionTitle("  Eixo\nSession\tNaming  "), "Eixo Session Naming");
  assert.equal(normalizeSessionTitle("   \x1b\n  "), null);
  assert.equal(normalizeSessionTitle(null), null);
  assert.equal(normalizeSessionTitle("a".repeat(120), 64)?.length, 64);
  assert.equal(normalizeSessionTitle("Add both harbors to the project", 24), "Add both harbors to the…");
  assert.equal(normalizeSessionTitle("Add both harbors to the project", 26), "Add both harbors to the…");

  assert.equal(supportsNativeSessionTitle("antigravity"), true);
  assert.equal(supportsNativeSessionTitle("acpRegistry"), true);
  assert.equal(supportsNativeSessionTitle("kiro"), false);
  assert.equal(supportsNativeSessionTitle("claudeAgent"), false);

  assert.equal(
    resolveNativeSessionTitle({
      driverKind: "antigravity",
      titleSource: "default",
      incomingTitle: "Eixo Session Naming",
    }),
    "Eixo Session Naming",
  );
  // Resumed/fallback titles can still upgrade to Antigravity's native summary.
  assert.equal(
    resolveNativeSessionTitle({
      driverKind: "antigravity",
      titleSource: "fallback",
      incomingTitle: "Model And Traits Picker",
    }),
    "Model And Traits Picker",
  );
  assert.equal(
    resolveNativeSessionTitle({
      driverKind: "antigravity",
      titleSource: "generated",
      incomingTitle: "Model And Traits Picker",
    }),
    "Model And Traits Picker",
  );
  // Explicit user-supplied titles (e.g. `/fork Custom`) are never overwritten.
  assert.equal(
    resolveNativeSessionTitle({
      driverKind: "antigravity",
      titleSource: "manual",
      incomingTitle: "Eixo Session Naming",
    }),
    null,
  );
  // Kiro focus updates and Claude echoes are ignored.
  assert.equal(
    resolveNativeSessionTitle({
      driverKind: "kiro",
      titleSource: "default",
      incomingTitle: "Read package.json and tsconfig.json",
    }),
    null,
  );
  assert.equal(
    resolveNativeSessionTitle({
      driverKind: "claudeAgent",
      titleSource: "default",
      incomingTitle: "Echoed title",
    }),
    null,
  );
});

test("sliceTranscriptSummaryToTurns and countKeptProviderTurns handle normal and resumed sessions", () => {
  const summary = [
    { role: "user" as const, text: "turn 1" },
    { role: "assistant" as const, text: "reply 1" },
    { role: "user" as const, text: "turn 2" },
    { role: "assistant" as const, text: "reply 2" },
    { role: "user" as const, text: "turn 3" },
    { role: "assistant" as const, text: "reply 3" },
  ];
  assert.deepEqual(sliceTranscriptSummaryToTurns(summary, 0, 3), []);
  assert.deepEqual(sliceTranscriptSummaryToTurns(summary, 1, 3), summary.slice(0, 2));
  assert.deepEqual(sliceTranscriptSummaryToTurns(summary, 2, 3), summary.slice(0, 4));
  assert.deepEqual(sliceTranscriptSummaryToTurns(summary, 3, 3), summary);

  // Resumed session: 5 total turns, window only holds turns 3..5; keeping 4 drops 1 turn.
  assert.deepEqual(sliceTranscriptSummaryToTurns(summary, 4, 5), summary.slice(0, 4));

  // One provider turn per UI turn.
  const plain = [1, 2, 3].map((uiTurn) => ({ uiTurn, providerTurns: uiTurn - 1 }));
  assert.equal(countKeptProviderTurns(plain, 0, 3), 0);
  assert.equal(countKeptProviderTurns(plain, 2, 3), 2);
  assert.equal(countKeptProviderTurns(plain, 3, 3), 3);

  // UI turn 1 got a continuation (two provider turns); UI turn 2 never reached the provider.
  const uneven = [
    { uiTurn: 1, providerTurns: 0 },
    { uiTurn: 2, providerTurns: 2 },
    { uiTurn: 3, providerTurns: 2 },
  ];
  assert.equal(countKeptProviderTurns(uneven, 1, 3), 2);
  assert.equal(countKeptProviderTurns(uneven, 2, 3), 2);

  // Resumed session: turns 1..5 predate this daemon, only the boundary right after them is known.
  const resumed = [{ uiTurn: 6, providerTurns: 0 }];
  assert.equal(countKeptProviderTurns(resumed, 4, 1), null);
  assert.equal(countKeptProviderTurns(resumed, 5, 1), 0);
  assert.equal(countKeptProviderTurns(resumed, 6, 1), 1);
  assert.equal(countKeptProviderTurns([], 3, 0), null);
});

test("normalizeToolSummary renders compaction and error items without gt-i18n crash", () => {
  const runningCompaction = normalizeToolSummary({
    id: "cmp-1",
    type: "compaction",
    status: "running",
    threadId: "t1",
    runId: "r1",
    nodeId: "n1",
    providerThreadId: "pt1",
    providerTurnId: "pturn1",
    ordinal: 1,
    createdAt: "2026-12-23T00:00:00.000Z",
    updatedAt: "2026-12-23T00:00:00.000Z",
  } as any);
  assert.equal(runningCompaction.actionKind, "compaction");
  assert.match(runningCompaction.label, /Compacting context/i);

  const doneCompaction = normalizeToolSummary({
    id: "cmp-2",
    type: "compaction",
    status: "completed",
    threadId: "t1",
    runId: "r1",
    nodeId: "n1",
    providerThreadId: "pt1",
    providerTurnId: "pturn1",
    ordinal: 2,
    createdAt: "2026-12-23T00:00:00.000Z",
    updatedAt: "2026-12-23T00:00:00.000Z",
  } as any);
  assert.match(doneCompaction.label, /Context compacted/i);

  const errItem = normalizeToolSummary({
    id: "err-1",
    type: "error",
    status: "failed",
    failure: { class: "provider_error", message: "Something broke" },
    threadId: "t1",
    runId: "r1",
    nodeId: "n1",
    providerThreadId: "pt1",
    providerTurnId: "pturn1",
    ordinal: 3,
    createdAt: "2026-12-23T00:00:00.000Z",
    updatedAt: "2026-12-23T00:00:00.000Z",
  } as any);
  assert.equal(errItem.actionKind, "error");
  assert.ok(errItem.label.length > 0);
});

test("command labels see through safe redirects and never call a compound command a read", () => {
  const kind = (input: string) =>
    normalizeToolSummary({ id: "c", type: "command_execution", status: "completed", input } as any).actionKind;
  assert.equal(kind("cat a 2>&1"), "read");
  assert.equal(kind("cat a 2>/dev/null"), "read");
  assert.equal(kind("grep '$(literal)' a"), "search");
  for (const cmd of [
    "cat a\nrm -rf b",
    "cat $(rm -rf b)",
    'cat "$(rm -rf b)"',
    'cat "a\'b $(rm -rf /) c\'d"',
    'cat "it\'s" $(rm -rf /tmp/x) "here\'s"',
    "cat <(rm -rf /tmp/x)",
    "sed --in-place=.bak -n 's/a/b/p' file",
    "fd -x rm {}",
    "fd --exec-batch rm",
    "find . -fls out.txt",
    "cat a 2>&1 > b",
    "cat a & rm b",
  ]) {
    assert.equal(kind(cmd), "command", cmd);
  }
  assert.equal(kind("fd main.rs"), "search");
});

test("a huge directory never hides the rest of the project from file search", () => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-walk-"));
  try {
    clearWorkspaceFilesCache();
    NodeFS.mkdirSync(NodePath.join(dir, "data"));
    for (let i = 0; i < 21_000; i += 1) NodeFS.closeSync(NodeFS.openSync(NodePath.join(dir, "data", `d${i}.bin`), "w"));
    NodeFS.mkdirSync(NodePath.join(dir, "src", "deep"), { recursive: true });
    NodeFS.writeFileSync(NodePath.join(dir, "src", "deep", "main.rs"), "");
    assert.deepEqual(listWorkspaceFiles(dir, "main.rs"), ["src/deep/main.rs"]);
  } finally {
    clearWorkspaceFilesCache();
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
});

test("thoughtSummaryLine caps single-line previews at 160 chars", () => {
  const giant = `Analyzing ${"x".repeat(5000)}`;
  const summary = thoughtSummaryLine(giant);
  assert.ok(summary.length <= 160, `expected <= 160 chars, got ${summary.length}`);
  assert.ok(summary.endsWith("…"));
});

test("formatToolBucketCounts and actionKindToGroupBucket produce expected O(1) summaries", () => {
  const counts = new Map<string, number>();
  for (const kind of ["read", "read", "edit", "command", "search", "mcp"]) {
    const b = actionKindToGroupBucket(kind);
    counts.set(b, (counts.get(b) ?? 0) + 1);
  }
  assert.equal(formatToolBucketCounts(counts), "Read 2 · Edited 1 · Ran 1 · Searched 1 · Tool 1");
});

test("listWorkspaceFiles cache serves repeated queries consistently", () => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-files-"));
  try {
    NodeFS.writeFileSync(NodePath.join(dir, "alpha.ts"), "");
    NodeFS.writeFileSync(NodePath.join(dir, "beta.rs"), "");
    clearWorkspaceFilesCache();
    const first = listWorkspaceFiles(dir, "alpha");
    const second = listWorkspaceFiles(dir, "alpha");
    assert.deepEqual(first, ["alpha.ts"]);
    assert.deepEqual(second, ["alpha.ts"]);
  } finally {
    clearWorkspaceFilesCache();
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
});

test("normalizeTokenUsage preserves cache hit percent, token breakdown, and cache TTL", () => {
  const res = normalizeTokenUsage(
    {
      usedTokens: 50_000,
      maxTokens: 200_000,
      inputTokens: 48_000,
      cachedInputTokens: 40_800,
      outputTokens: 2_000,
      reasoningOutputTokens: 500,
      promptCacheTtlMs: 3_600_000,
      promptCacheExpiresAt: "2026-12-23T17:00:00.000Z",
    },
    null,
  );
  assert.ok(res);
  assert.equal(res.next.inputTokens, 48_000);
  assert.equal(res.next.cachedInputTokens, 40_800);
  assert.equal(res.next.outputTokens, 2_000);
  assert.equal(res.next.reasoningOutputTokens, 500);
  assert.equal(res.next.cacheHitPercent, 85);
  assert.equal(res.next.promptCacheTtlMs, 3_600_000);
  assert.equal(res.next.promptCacheExpiresAt, "2026-12-23T17:00:00.000Z");
});
