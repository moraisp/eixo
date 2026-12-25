import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import {
  backgroundTasksEqual,
  buildBackgroundTaskSnapshots,
  clearAntigravityTaskLogCache,
  countPendingBackgroundTasks,
  detectBackgroundCommandTask,
  extractProviderLogPath,
  pruneStaleFilesInDir,
  readTailUtf8,
  resolveAntigravityTaskLogPath,
  sanitizeBgLogToken,
} from "../src/backgroundTasks.ts";

test("readTailUtf8 reads bounded tail from large files and aligns to newline", () => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-tail-"));
  try {
    const p = NodePath.join(dir, "big.log");
    const lines = Array.from({ length: 1000 }, (_, i) => `line-${String(i).padStart(4, "0")}-${"z".repeat(40)}`).join("\n");
    NodeFS.writeFileSync(p, lines, "utf8");

    const small = readTailUtf8(p, 1024 * 1024);
    assert.equal(small.truncated, false);
    assert.equal(small.text, lines);

    const tail = readTailUtf8(p, 2048);
    assert.equal(tail.truncated, true);
    assert.ok(tail.text.length <= 2048);
    assert.ok(tail.text.startsWith("line-"), `expected newline alignment, got: ${tail.text.slice(0, 30)}`);
    assert.ok(tail.text.endsWith(lines.slice(-40)));
  } finally {
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
});

test("pruneStaleFilesInDir removes only files older than maxAgeMs", () => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-stale-"));
  try {
    const now = Date.now();
    const oldF = NodePath.join(dir, "old.bin");
    const newF = NodePath.join(dir, "new.bin");
    NodeFS.writeFileSync(oldF, "abc");
    NodeFS.writeFileSync(newF, "def");
    const oldDate = new Date(now - 20 * 24 * 3600 * 1000);
    NodeFS.utimesSync(oldF, oldDate, oldDate);

    const res = pruneStaleFilesInDir(dir, {
      maxAgeMs: 14 * 24 * 3600 * 1000,
      protectRecentMs: 24 * 3600 * 1000,
      nowMs: now,
    });
    assert.equal(res.removed, 1);
    assert.equal(NodeFS.existsSync(oldF), false);
    assert.equal(NodeFS.existsSync(newF), true);
  } finally {
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
});

test("resolveAntigravityTaskLogPath caches transcript parse and invalidates on update", () => {
  const runtimeDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-agy-cache-"));
  try {
    clearAntigravityTaskLogCache();
    const threadId = "conv-test-1";
    const sysGen = NodePath.join(
      runtimeDir,
      "userdata",
      "providers",
      "antigravity",
      "hash1",
      "antigravity-acp",
      "brain",
      threadId,
      ".system_generated",
    );
    const tasksDir = NodePath.join(sysGen, "tasks");
    const logsDir = NodePath.join(sysGen, "logs");
    NodeFS.mkdirSync(tasksDir, { recursive: true });
    NodeFS.mkdirSync(logsDir, { recursive: true });
    const log1 = NodePath.join(tasksDir, "task-aaa.log");
    NodeFS.writeFileSync(log1, "running...\n");
    const transcript = NodePath.join(logsDir, "transcript.jsonl");
    const startLine = JSON.stringify({
      status: "RUNNING",
      content: "Tool is running as a background task with task id: conv-test-1/task-aaa\ncmd: cargo test",
    });
    NodeFS.writeFileSync(transcript, `${startLine}\n`);

    const hit1 = resolveAntigravityTaskLogPath(runtimeDir, threadId, "cargo test", new Set(), {
      strictCommandMatch: true,
      allowDirFallback: false,
    });
    assert.equal(hit1, log1);
    const hit2 = resolveAntigravityTaskLogPath(runtimeDir, threadId, "cargo test", new Set(), {
      strictCommandMatch: true,
      allowDirFallback: false,
    });
    assert.equal(hit2, log1);

    // Append completion line -> cache invalidates by size/mtime and returns null.
    const doneLine = JSON.stringify({
      type: "SYSTEM_MESSAGE",
      content: 'Task id "conv-test-1/task-aaa" finished.',
    });
    NodeFS.appendFileSync(transcript, `${doneLine}\n`);
    const hit3 = resolveAntigravityTaskLogPath(runtimeDir, threadId, "cargo test", new Set(), {
      strictCommandMatch: true,
      allowDirFallback: false,
    });
    assert.equal(hit3, null);
  } finally {
    clearAntigravityTaskLogCache();
    NodeFS.rmSync(runtimeDir, { recursive: true, force: true });
  }
});

test("countPendingBackgroundTasks counts awaited commands, subagents, and background tasks only", () => {
  assert.equal(countPendingBackgroundTasks(undefined), 0);
  assert.equal(countPendingBackgroundTasks([]), 0);
  assert.equal(
    countPendingBackgroundTasks([
      { kind: "command", awaited: true },
      { kind: "command" }, // non-awaited daemon terminal
      { kind: "subagent" },
      { kind: "background_task" },
    ]),
    3,
  );
});

test("buildBackgroundTaskSnapshots resolves items, preserves startedAtMs, deduplicates, and sanitizes log tokens", () => {
  assert.equal(sanitizeBgLogToken("../../etc/passwd"), "____etc_passwd");
  assert.equal(sanitizeBgLogToken("..."), "task");
  assert.equal(sanitizeBgLogToken("bg_task-1.log"), "bg_task-1.log");
  assert.equal(
    extractProviderLogPath(
      "Tool is running as a background task with task id: abc/task-1\nTask logs are available at: file:///tmp/tasks/task-1.log\n",
    ),
    "/tmp/tasks/task-1.log",
  );
  assert.equal(extractProviderLogPath('{"output_file": "/tmp/claude/bg.out"}'), "/tmp/claude/bg.out");
  assert.equal(
    extractProviderLogPath(
      "Command running in background with ID: b1. Output is being written to: /tmp/claude-1000/-tmp-a/tasks/b1.output. You will be notified when it completes.",
    ),
    "/tmp/claude-1000/-tmp-a/tasks/b1.output",
  );
  assert.equal(extractProviderLogPath("plain output"), null);

  const itemCache = new Map([
    [
      "item-cmd-1",
      {
        id: "item-cmd-1",
        type: "command_execution",
        input: "npm run dev -- --port 5173\nsecond line",
        nativeItemRef: { nativeId: "native-1" },
      } as never,
    ],
  ]);
  const startedAt = new Map<string, number>([["t-1", 1000]]);
  const snaps = buildBackgroundTaskSnapshots(
    [
      { taskId: "t-1", kind: "command", nativeItemId: "native-1" },
      { taskId: "t-1", kind: "command", nativeItemId: "native-1" }, // duplicate
      { taskId: "t-2", kind: "monitor", description: "Watch build", awaited: true },
    ],
    itemCache,
    startedAt,
    (taskId) => `/tmp/bg/${taskId}.log`,
    5000,
  );
  assert.equal(snaps.length, 2);
  assert.equal(snaps[0]?.taskId, "t-1");
  assert.equal(snaps[0]?.itemId, "item-cmd-1");
  assert.equal(snaps[0]?.label, "npm run dev -- --port 5173");
  assert.equal(snaps[0]?.startedAtMs, 1000);
  assert.equal(snaps[0]?.logPath, "/tmp/bg/t-1.log");
  assert.equal(snaps[1]?.taskId, "t-2");
  assert.equal(snaps[1]?.label, "Watch build");
  assert.equal(snaps[1]?.awaited, true);
  assert.equal(snaps[1]?.startedAtMs, 5000);
  assert.equal(backgroundTasksEqual(snaps, [...snaps]), true);
  assert.equal(backgroundTasksEqual(snaps, [snaps[0]!]), false);
});

test("resolveAntigravityTaskLogPath locates live RUNNING Antigravity task log from transcript", () => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-agy-log-"));
  try {
    const sysGen = NodePath.join(
      tmp,
      "userdata",
      "providers",
      "antigravity",
      "hash123",
      "antigravity-acp",
      "brain",
      "conv-1",
      ".system_generated",
    );
    NodeFS.mkdirSync(NodePath.join(sysGen, "tasks"), { recursive: true });
    NodeFS.mkdirSync(NodePath.join(sysGen, "logs"), { recursive: true });
    const log1 = NodePath.join(sysGen, "tasks", "task-10.log");
    const log2 = NodePath.join(sysGen, "tasks", "task-11.log");
    NodeFS.writeFileSync(log1, "old output\n");
    NodeFS.writeFileSync(log2, "live tick 1\n");
    NodeFS.writeFileSync(
      NodePath.join(sysGen, "logs", "transcript.jsonl"),
      [
        JSON.stringify({
          status: "DONE",
          content: "Tool is running as a background task with task id: conv-1/task-10\nTask Description: old cmd",
        }),
        JSON.stringify({
          status: "RUNNING",
          content: "Tool is running as a background task with task id: conv-1/task-11\nTask Description: npm run dev",
        }),
      ].join("\n") + "\n",
    );
    const found = resolveAntigravityTaskLogPath(tmp, "conv-1", "npm run dev", new Set());
    assert.equal(found, log2);
    // Respects claimed paths so two tasks don't collide
    const second = resolveAntigravityTaskLogPath(tmp, "conv-1", "other", new Set([log2]));
    assert.equal(second, log1);
  } finally {
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  }
});

test("resolveAntigravityTaskLogPath ignores append-only finished/canceled tasks and rejects unrelated foreground commands in strict mode", () => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-agy-log-strict-"));
  try {
    const sysGen = NodePath.join(
      tmp,
      "userdata",
      "providers",
      "antigravity",
      "hash123",
      "antigravity-acp",
      "brain",
      "conv-2",
      ".system_generated",
    );
    NodeFS.mkdirSync(NodePath.join(sysGen, "tasks"), { recursive: true });
    NodeFS.mkdirSync(NodePath.join(sysGen, "logs"), { recursive: true });
    const logFinished = NodePath.join(sysGen, "tasks", "task-128.log");
    const logCanceled = NodePath.join(sysGen, "tasks", "task-129.log");
    const logLive = NodePath.join(sysGen, "tasks", "task-130.log");
    NodeFS.writeFileSync(logFinished, "finished output\n");
    NodeFS.writeFileSync(logCanceled, "canceled output\n");
    NodeFS.writeFileSync(logLive, "live ssh output\n");
    NodeFS.writeFileSync(
      NodePath.join(sysGen, "logs", "transcript.jsonl"),
      [
        JSON.stringify({
          status: "RUNNING",
          type: "GENERIC",
          content:
            "Tool is running as a background task with task id: conv-2/task-128\nTask Description: ssh macbook test",
        }),
        JSON.stringify({
          status: "DONE",
          type: "SYSTEM_MESSAGE",
          content:
            '[Message] sender=conv-2/task-128 content=Task id "conv-2/task-128" finished with result:\nCommand exited with code 0.',
        }),
        JSON.stringify({
          status: "RUNNING",
          type: "GENERIC",
          content:
            "Tool is running as a background task with task id: conv-2/task-129\nTask Description: sleep 60",
        }),
        JSON.stringify({
          status: "DONE",
          type: "GENERIC",
          content: 'Task "conv-2/task-129" cancelled.',
        }),
        JSON.stringify({
          status: "RUNNING",
          type: "GENERIC",
          content:
            "Tool is running as a background task with task id: conv-2/task-130\nTask Description: ssh host long-job",
        }),
      ].join("\n") + "\n",
    );

    const strictOpts = { strictCommandMatch: true, allowDirFallback: false } as const;
    // Finished and canceled tasks must NOT match even with matching commands.
    assert.equal(resolveAntigravityTaskLogPath(tmp, "conv-2", "ssh macbook test", new Set(), strictOpts), null);
    assert.equal(resolveAntigravityTaskLogPath(tmp, "conv-2", "sleep 60", new Set(), strictOpts), null);
    // Unrelated foreground command (e.g. grep) must NOT match an active unrelated task or stale task-*.log.
    assert.equal(
      resolveAntigravityTaskLogPath(tmp, "conv-2", 'grep -n "sessionUsage" bridge/src/bridge.ts', new Set(), strictOpts),
      null,
    );
    // Genuine live RUNNING task matches its own command.
    assert.equal(
      resolveAntigravityTaskLogPath(tmp, "conv-2", "ssh host long-job", new Set(), strictOpts),
      logLive,
    );
  } finally {
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  }
});

test("detectBackgroundCommandTask flags detached running commands and ignores foreground or finished commands", () => {
  const detached = detectBackgroundCommandTask({
    id: "cmd-bg-1",
    type: "command_execution",
    status: "running",
    input: "bash -c 'sleep 30'",
    output:
      "Tool is running as a background task with task id: conv/task-800\nTask logs are available at: file:///tmp/task-800.log\n",
    nativeItemRef: { nativeId: "call_800" },
  } as never);
  assert.deepEqual(detached, {
    taskId: "call_800",
    kind: "command",
    itemId: "cmd-bg-1",
    nativeItemId: "call_800",
    command: "bash -c 'sleep 30'",
    description: null,
  });

  const finished = detectBackgroundCommandTask({
    id: "cmd-bg-1",
    type: "command_execution",
    status: "completed",
    input: "bash -c 'sleep 30'",
    output: "Tool is running as a background task with task id: conv/task-800\n",
  } as never);
  assert.equal(finished, null);

  const fg = detectBackgroundCommandTask({
    id: "cmd-fg-1",
    type: "command_execution",
    status: "running",
    input: "cargo test",
    output: "Compiling eixo v0.1.0\n",
  } as never);
  assert.equal(fg, null);

  const deltaOnly = detectBackgroundCommandTask(
    {
      id: "cmd-bg-2",
      type: "command_execution",
      status: "running",
      input: "npm run dev",
      output: "",
    } as never,
    "Task logs are available at: file:///tmp/dev.log\n",
  );
  assert.equal(deltaOnly?.taskId, "cmd-bg-2");
});
