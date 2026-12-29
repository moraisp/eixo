#!/usr/bin/env node
/**
 * Reproducible micro-benchmark for SessionFileRollbackStore capture latency,
 * event-loop responsiveness (1 ms timer gaps), and retained metadata memory.
 *
 * Run from repo root:
 *   node scripts/bench-rollback.mjs
 *
 * Automatically re-execs with `--expose-gc` if `global.gc` is unavailable.
 */
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";
import { performance } from "node:perf_hooks";

if (typeof global.gc !== "function") {
  const res = spawnSync(
    process.execPath,
    ["--expose-gc", ...process.execArgv, NodeURL.fileURLToPath(import.meta.url), ...process.argv.slice(2)],
    { stdio: "inherit" },
  );
  process.exit(res.status ?? 1);
}

const __dirname = NodePath.dirname(NodeURL.fileURLToPath(import.meta.url));
const REPO_ROOT = NodePath.resolve(__dirname, "..");

const { SessionFileRollbackStore } = await import(
  NodeURL.pathToFileURL(NodePath.join(REPO_ROOT, "bridge/src/fileRollback.ts")).href
);

function median(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
}

function initGit(cwd) {
  execFileSync("git", ["init", "-q"], { cwd });
  execFileSync("git", ["config", "user.name", "Bench"], { cwd });
  execFileSync("git", ["config", "user.email", "bench@example.com"], { cwd });
  NodeFS.writeFileSync(NodePath.join(cwd, "README.md"), "bench\n");
  execFileSync("git", ["add", "."], { cwd });
  execFileSync("git", ["commit", "-q", "-m", "init"], { cwd });
}

function populateFiles(dir, count, content = "hello") {
  const subdirs = 50;
  for (let d = 0; d < subdirs; d += 1) {
    NodeFS.mkdirSync(NodePath.join(dir, `d${String(d).padStart(2, "0")}`), { recursive: true });
  }
  for (let i = 0; i < count; i += 1) {
    const sub = `d${String(i % subdirs).padStart(2, "0")}`;
    NodeFS.writeFileSync(NodePath.join(dir, sub, `f${String(i).padStart(5, "0")}.txt`), content);
  }
}

async function measureWithEventLoopProbe(fn) {
  let lastTick = performance.now();
  let maxGap = 0;
  let ticks = 0;
  const timer = setInterval(() => {
    const now = performance.now();
    const gap = now - lastTick;
    if (gap > maxGap) maxGap = gap;
    lastTick = now;
    ticks += 1;
  }, 1);
  const t0 = performance.now();
  try {
    const result = await fn();
    const now = performance.now();
    const finalGap = now - lastTick;
    if (finalGap > maxGap) maxGap = finalGap;
    return { wallMs: now - t0, maxGapMs: maxGap, ticks, result };
  } finally {
    clearInterval(timer);
  }
}

const tmpDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-bench-rollback-"));

try {
  console.log("=== FILE ROLLBACK PERFORMANCE BENCHMARK ===");
  console.log(`Node ${process.version}, platform=${process.platform}/${process.arch}`);

  // 1. Warm empty Git repo capture
  const emptyGit = NodePath.join(tmpDir, "empty-git");
  NodeFS.mkdirSync(emptyGit);
  initGit(emptyGit);
  {
    const store = new SessionFileRollbackStore(emptyGit);
    for (let i = 1; i <= 3; i += 1) await store.captureBeforeTurn(i);
    const times = [];
    for (let i = 4; i <= 18; i += 1) {
      const t0 = performance.now();
      await store.captureBeforeTurn(i);
      times.push(performance.now() - t0);
    }
    console.log(
      `${"1. warm empty Git capture (median of 15)".padEnd(50)} ${median(times).toFixed(2).padStart(8)} ms`,
    );
  }

  // 2. Populated Git repo: 5,000 untracked identical 5-byte files (single capture + 1 ms timer gap)
  const popGit = NodePath.join(tmpDir, "pop-git-5k");
  NodeFS.mkdirSync(popGit);
  initGit(popGit);
  populateFiles(popGit, 5_000, "hello");
  {
    const store = new SessionFileRollbackStore(popGit);
    // Warmup
    for (let i = 1; i <= 2; i += 1) await store.captureBeforeTurn(i);
    store.clear();

    const walls = [];
    const gaps = [];
    const tickCounts = [];
    let lastSnap = null;
    for (let i = 1; i <= 9; i += 1) {
      const m = await measureWithEventLoopProbe(() => store.captureBeforeTurn(i));
      walls.push(m.wallMs);
      gaps.push(m.maxGapMs);
      tickCounts.push(m.ticks);
      lastSnap = m.result;
    }
    assert.equal(lastSnap?.mode, "git", "benchmark 2 must capture in git mode");
    assert.equal(lastSnap?.entries.size, 5_000, "benchmark 2 must capture all 5,000 untracked files");
    console.log(
      `${"2. Git 5,000 untracked 5B files (median of 9)".padEnd(50)} ${median(walls).toFixed(2).padStart(8)} ms  ` +
        `1ms-gap median=${median(gaps).toFixed(2)}ms max=${Math.max(...gaps).toFixed(2)}ms ticks=${median(tickCounts).toFixed(0)} entries=${lastSnap.entries.size}`,
    );
  }

  // 3. 64-turn retention memory & metadata footprint (5,000 untracked identical 5-byte files x 64)
  {
    const store = new SessionFileRollbackStore(popGit);
    let totalEntriesObserved = 0;
    for (let turn = 1; turn <= 64; turn += 1) {
      const snap = await store.captureBeforeTurn(turn);
      assert.equal(snap.mode, "git");
      assert.equal(snap.entries.size, 5_000);
      totalEntriesObserved = snap.entries.size;
    }
    global.gc();
    global.gc();
    const heapWhileRetained = process.memoryUsage().heapUsed;
    const keptTurns = store.capturedTurns.length;
    const retainedEntries = typeof store.retainedEntryCount === "number"
      ? store.retainedEntryCount
      : keptTurns * totalEntriesObserved;
    const blobBytes = store.blobBytes;
    assert.equal(blobBytes, 5, "identical 5B files must deduplicate to 5 blob bytes");
    store.clear();
    global.gc();
    global.gc();
    const heapAfterClear = process.memoryUsage().heapUsed;
    const retainedMiB = Math.max(0, (heapWhileRetained - heapAfterClear) / (1024 * 1024));
    console.log(
      `${"3. Git 5,000 files x 64 turns (retained heap)".padEnd(50)} ${retainedMiB.toFixed(2).padStart(7)} MiB  ` +
        `kept=${keptTurns}/64 evicted=${64 - keptTurns} entries=${retainedEntries} blobs=${blobBytes}B`,
    );
  }

  // 4. Non-Git workspace: 1,000 tiny 5-byte files (wall time + 1 ms timer gap)
  const nonGit = NodePath.join(tmpDir, "nongit-1k");
  NodeFS.mkdirSync(nonGit);
  populateFiles(nonGit, 1_000, "hello");
  {
    const store = new SessionFileRollbackStore(nonGit);
    for (let i = 1; i <= 2; i += 1) await store.captureBeforeTurn(i);
    store.clear();

    const walls = [];
    const gaps = [];
    const tickCounts = [];
    let lastSnap = null;
    for (let i = 1; i <= 7; i += 1) {
      const m = await measureWithEventLoopProbe(() => store.captureBeforeTurn(i));
      walls.push(m.wallMs);
      gaps.push(m.maxGapMs);
      tickCounts.push(m.ticks);
      lastSnap = m.result;
    }
    assert.equal(lastSnap?.mode, "nongit", "benchmark 4 must capture in nongit mode");
    assert.equal(lastSnap?.entries.size, 1_000, "benchmark 4 must capture all 1,000 files");
    console.log(
      `${"4. non-Git 1,000 5B files (median of 7)".padEnd(50)} ${median(walls).toFixed(2).padStart(8)} ms  ` +
        `1ms-gap median=${median(gaps).toFixed(2)}ms max=${Math.max(...gaps).toFixed(2)}ms ticks=${median(tickCounts).toFixed(0)} entries=${lastSnap.entries.size}`,
    );
  }
} finally {
  NodeFS.rmSync(tmpDir, { recursive: true, force: true });
}
