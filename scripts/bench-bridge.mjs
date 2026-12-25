#!/usr/bin/env node
/**
 * Reproducible bridge micro-benchmark suite for eixo.
 *
 * Run from repo root or bridge/:
 *   node scripts/bench-bridge.mjs
 *
 * Uses deterministic synthetic fixtures by default (so runs are comparable across machines
 * and over time) and also prints the local eixo disk footprint snapshot.
 */
import { spawn } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeNet from "node:net";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import { performance } from "node:perf_hooks";

import { isolatedEnv } from "./e2e/rpc.mjs";

const __dirname = NodePath.dirname(NodeURL.fileURLToPath(import.meta.url));
const REPO_ROOT = NodePath.resolve(__dirname, "..");

const { installTuiInstructionHooks } = await import(
  NodeURL.pathToFileURL(NodePath.join(REPO_ROOT, "bridge/src/tuiInstructionHooks.ts")).href
);
installTuiInstructionHooks();

const {
  MAX_BG_LOG_TAIL_BYTES,
  clearAntigravityTaskLogCache,
  readTailUtf8,
  resolveAntigravityTaskLogPath,
} = await import(NodeURL.pathToFileURL(NodePath.join(REPO_ROOT, "bridge/src/backgroundTasks.ts")).href);
const {
  actionKindToGroupBucket,
  clearWorkspaceFilesCache,
  formatToolBucketCounts,
  listWorkspaceFiles,
  normalizeToolSummary,
  thoughtSummaryLine,
} = await import(NodeURL.pathToFileURL(NodePath.join(REPO_ROOT, "bridge/src/presenter.ts")).href);
const { listMergedSkills, resolveDisabledSkillSets } = await import(
  NodeURL.pathToFileURL(NodePath.join(REPO_ROOT, "bridge/src/skillsMcpBridge.ts")).href
);

/** Starts daemons as the TUI does, one after the other, until each can be connected to. */
async function benchDaemonStart(root) {
  const socketPath = NodePath.join(root, "sock");
  const env = isolatedEnv(root, { EIXO_SOCKET: socketPath, NODE_COMPILE_CACHE: NodePath.join(root, "compile-cache") });
  const flags = ["--max-old-space-size=256", "--max-semi-space-size=8"];
  const canConnect = () =>
    new Promise((resolve) => {
      const socket = NodeNet.connect(socketPath, () => (socket.destroy(), resolve(true))).on("error", () => resolve(false));
    });
  const times = [];
  let memory = "";
  for (let i = 0; i < 6; i++) {
    const startedAt = performance.now();
    const daemon = spawn(process.execPath, [...flags, NodePath.join(REPO_ROOT, "bridge/src/daemon.ts")], { env, stdio: "ignore" });
    const ended = new Promise((resolve) => daemon.once("exit", resolve));
    while (daemon.exitCode === null && !(await canConnect())) await new Promise((r) => setTimeout(r, 5));
    if (daemon.exitCode !== null) throw new Error("The daemon did not start");
    times.push(performance.now() - startedAt);
    const status = `/proc/${daemon.pid}/status`;
    if (NodeFS.existsSync(status)) memory = `rss=${(/VmRSS:\s+(\d+)/.exec(NodeFS.readFileSync(status, "utf8"))[1] / 1024).toFixed(0)}MB`;
    daemon.kill("SIGTERM");
    await ended;
  }
  // The first one fills the compile cache.
  const [first, ...rest] = times;
  const median = rest.sort((a, b) => a - b)[2];
  console.log(`${"8. start the daemon (median of 5)".padEnd(48)} ${median.toFixed(2).padStart(9)} ms  first=${first.toFixed(0)}ms ${memory}`);
}

function bench(name, fn) {
  const t0 = performance.now();
  const extra = fn();
  const ms = performance.now() - t0;
  console.log(`${name.padEnd(48)} ${ms.toFixed(2).padStart(9)} ms  ${extra ?? ""}`);
  return { name, ms, extra };
}

const tmpDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-bench-bridge-"));

try {
  console.log("=== BRIDGE PERFORMANCE BENCHMARK ===");

  // Fixture 1: 2 MB Antigravity transcript with completed background task + tasks dir
  const runtimeDir = NodePath.join(tmpDir, "runtime");
  const threadId = "bench-thread-0001";
  const sysGen = NodePath.join(
    runtimeDir,
    "userdata/providers/antigravity/benchhash/antigravity-acp/brain",
    threadId,
    ".system_generated",
  );
  NodeFS.mkdirSync(NodePath.join(sysGen, "tasks"), { recursive: true });
  NodeFS.mkdirSync(NodePath.join(sysGen, "logs"), { recursive: true });
  const padLine = JSON.stringify({ type: "GENERIC", content: "x".repeat(400) }) + "\n";
  NodeFS.writeFileSync(
    NodePath.join(sysGen, "logs/transcript.jsonl"),
    padLine.repeat(4500) +
      JSON.stringify({
        status: "RUNNING",
        content: `Tool is running as a background task with task id: ${threadId}/task-1\ncmd: cargo test`,
      }) +
      "\n" +
      JSON.stringify({
        type: "SYSTEM_MESSAGE",
        content: `Task id "${threadId}/task-1" finished.`,
      }) +
      "\n",
  );

  // 1. resolveAntigravityTaskLogPath (50 calls on 2 MB transcript)
  clearAntigravityTaskLogCache();
  bench("1. resolveAntigravityTaskLogPath (50 calls)", () => {
    const claimed = new Set();
    let hits = 0;
    for (let i = 0; i < 50; i += 1) {
      const p = resolveAntigravityTaskLogPath(runtimeDir, threadId, "cargo test", claimed, {
        strictCommandMatch: true,
        allowDirFallback: false,
      });
      if (p) hits += 1;
    }
    return `hits=${hits}`;
  });

  // 2. listWorkspaceFiles across 20 '@' keystrokes
  clearWorkspaceFilesCache();
  bench("2. listWorkspaceFiles (20 keystrokes)", () => {
    const q = "src/ui/overlays/mod.rs";
    let total = 0;
    for (let i = 1; i <= q.length; i += 1) {
      total += listWorkspaceFiles(REPO_ROOT, q.slice(0, i)).length;
    }
    total += listWorkspaceFiles(REPO_ROOT, "bridge").length;
    total += listWorkspaceFiles(REPO_ROOT, "settings").length;
    return `results=${total}`;
  });

  // 3. listMergedSkills across 20 '/' keystrokes
  bench("3. listMergedSkills (20 keystrokes)", () => {
    let total = 0;
    for (let i = 0; i < 20; i += 1) {
      total += listMergedSkills(REPO_ROOT, []).length;
    }
    return `skills_seen=${total}`;
  });

  // 4. resolveDisabledSkillSets (60 skills x 50 builds)
  const cfgDir = NodePath.join(tmpDir, "config");
  NodeFS.mkdirSync(cfgDir, { recursive: true });
  NodeFS.writeFileSync(
    NodePath.join(cfgDir, "skills.json"),
    JSON.stringify({ disabledGlobal: ["openai-docs"], disabledByProject: {} }),
  );
  bench("4. resolveDisabledSkillSets (60 skills x 50)", () => {
    const names = Array.from({ length: 60 }, (_, i) => (i % 5 === 0 ? "openai-docs" : `skill-${i}`));
    let disabled = 0;
    for (let r = 0; r < 50; r += 1) {
      const sets = resolveDisabledSkillSets(cfgDir, REPO_ROOT);
      for (const n of names) {
        if (sets.globalSet.has(n) || sets.projectSet.has(n)) disabled += 1;
      }
    }
    return `disabled_hits=${disabled}`;
  });

  // 5. tool.updated normalization + O(1) incremental bucket counts + IPC JSON bytes
  bench("5. tool.updated (400 events, 200 tools)", () => {
    const bucketByItem = new Map();
    const bucketCounts = new Map();
    let wireBytes = 0;
    const bigOut = "line of command output with typical cargo/rg content\n".repeat(160);
    for (let i = 0; i < 200; i += 1) {
      const item = {
        id: `turn-item:provider:antigravity:native-item:call_${i}`,
        threadId: "thread:s-bench",
        turnId: "turn:1",
        type: "command_execution",
        status: "running",
        input: `rg -n "pattern_${i}" src/ bridge/src/`,
        output: bigOut,
        exitCode: null,
        createdAt: "2026-12-23T19:00:00Z",
      };
      for (const st of ["running", "completed"]) {
        const cur = { ...item, status: st, exitCode: st === "completed" ? 0 : null };
        const summary = normalizeToolSummary(cur);
        const bucket = actionKindToGroupBucket(summary.actionKind);
        const prev = bucketByItem.get(cur.id);
        if (prev !== bucket) {
          if (prev !== undefined) {
            const c = bucketCounts.get(prev) ?? 0;
            if (c <= 1) bucketCounts.delete(prev);
            else bucketCounts.set(prev, c - 1);
          }
          bucketByItem.set(cur.id, bucket);
          bucketCounts.set(bucket, (bucketCounts.get(bucket) ?? 0) + 1);
        }
        const groupSummary = formatToolBucketCounts(bucketCounts);
        wireBytes += Buffer.byteLength(
          JSON.stringify({ event: "tool.updated", sessionId: "s-bench", payload: { summary, groupSummary, seq: i } }),
        );
      }
    }
    return `wire=${(wireBytes / 1024).toFixed(1)}KB`;
  });

  // 6. assistant.delta + reasoning.delta IPC serialization (200 flushes -> 20 KB)
  bench("6. stream delta IPC (200 flushes -> 20KB)", () => {
    const chunk = "a".repeat(100);
    let acc = "";
    let wireBytes = 0;
    for (let i = 0; i < 200; i += 1) {
      acc += chunk;
      const summary = thoughtSummaryLine(acc);
      wireBytes += Buffer.byteLength(
        JSON.stringify({ event: "assistant.delta", sessionId: "s-bench", payload: { itemId: "a1", delta: chunk, completed: false } }),
      );
      wireBytes += Buffer.byteLength(
        JSON.stringify({ event: "reasoning.delta", sessionId: "s-bench", payload: { itemId: "r1", delta: chunk, summary, completed: false, seq: 1 } }),
      );
    }
    return `wire=${(wireBytes / 1024).toFixed(1)}KB`;
  });

  // 7. subscribeCommand bounded readTailUtf8 on a 48 MB log file
  const bigLog = NodePath.join(tmpDir, "big-task.log");
  const line = "compiling crate module_name step output line with typical cargo log padding\n";
  NodeFS.writeFileSync(bigLog, Buffer.from(line.repeat(650_000), "utf8")); // ~47.8 MB
  bench("7. subscribeCommand bounded readTailUtf8 (48MB)", () => {
    const tail = readTailUtf8(bigLog, MAX_BG_LOG_TAIL_BYTES);
    const wire = Buffer.byteLength(
      JSON.stringify({
        event: "command_output.frame",
        sessionId: "s-1",
        payload: { itemId: "t7", kind: "replace", text: tail.text, truncated: tail.truncated, running: true },
      }),
    );
    return `read=${(tail.text.length / 1024).toFixed(1)}KB wire=${(wire / 1024).toFixed(1)}KB truncated=${tail.truncated}`;
  });

  await benchDaemonStart(tmpDir);

  // Local disk footprint snapshot (informational)
  const dirSize = (dir) => {
    if (!NodeFS.existsSync(dir)) return { bytes: 0, files: 0 };
    let bytes = 0;
    let files = 0;
    const walk = (d) => {
      for (const ent of NodeFS.readdirSync(d, { withFileTypes: true })) {
        const p = NodePath.join(d, ent.name);
        if (ent.isDirectory()) walk(p);
        else if (ent.isFile()) {
          bytes += NodeFS.statSync(p).size;
          files += 1;
        }
      }
    };
    walk(dir);
    return { bytes, files };
  };
  const dataDir = NodePath.join(NodeOS.homedir(), ".local/share/eixo");
  const mediaStat = dirSize(NodePath.join("/tmp", `eixo-media-${process.getuid?.() ?? 1000}`));
  const attachStat = dirSize(NodePath.join(dataDir, "runtime/userdata/attachments"));
  const sessStat = dirSize(NodePath.join(dataDir, "sessions"));
  const logSize = NodeFS.existsSync(NodePath.join(dataDir, "logs/daemon.log"))
    ? NodeFS.statSync(NodePath.join(dataDir, "logs/daemon.log")).size
    : 0;
  console.log("\n=== LOCAL DISK FOOTPRINT SNAPSHOT ===");
  console.log(`  /tmp/eixo-media:    ${(mediaStat.bytes / 1024 / 1024).toFixed(2)} MB (${mediaStat.files} files)`);
  console.log(`  userdata/attachments: ${(attachStat.bytes / 1024 / 1024).toFixed(2)} MB (${attachStat.files} files)`);
  console.log(`  sessions/*.jsonl:     ${(sessStat.bytes / 1024 / 1024).toFixed(2)} MB (${sessStat.files} files)`);
  console.log(`  logs/daemon.log:      ${(logSize / 1024).toFixed(1)} KB`);
} finally {
  NodeFS.rmSync(tmpDir, { recursive: true, force: true });
}
