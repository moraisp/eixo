import assert from "node:assert/strict";
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";

import {
  cursorSdkIndexDbPath,
  inspectCursorCompactionRun,
} from "../src/cursorCompaction.ts";

function createCursorIndexDb(
  homeDir: string,
  workspaceRef: string,
  opts: { readonly hashAlgo?: "sha256" | "md5" } = {},
): string {
  const slug = workspaceRef
    .replace(/[^a-zA-Z0-9]/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-+|-+$/g, "");
  const hash = NodeCrypto.createHash(opts.hashAlgo ?? "sha256")
    .update(workspaceRef)
    .digest("hex");
  const dir = NodePath.join(homeDir, ".cursor", "projects", slug, "sdk-agent-store", hash);
  NodeFS.mkdirSync(dir, { recursive: true });
  const dbPath = NodePath.join(dir, "index.db");
  const db = new DatabaseSync(dbPath);
  try {
    db.exec(`
      CREATE TABLE IF NOT EXISTS runs (
        run_id TEXT PRIMARY KEY,
        agent_id TEXT NOT NULL,
        turn_number INTEGER NOT NULL,
        status TEXT NOT NULL,
        start_checkpoint_ref_json TEXT,
        latest_checkpoint_ref_json TEXT,
        result TEXT,
        resume TEXT
      );
    `);
  } finally {
    db.close();
  }
  return dbPath;
}

function insertRun(
  dbPath: string,
  row: {
    readonly runId: string;
    readonly agentId: string;
    readonly turnNumber: number;
    readonly status: string;
    readonly startCp?: string | null;
    readonly latestCp?: string | null;
    readonly result?: string | null;
    readonly resume?: string | null;
  },
): void {
  const db = new DatabaseSync(dbPath);
  try {
    db.prepare(
      "INSERT INTO runs (run_id, agent_id, turn_number, status, start_checkpoint_ref_json, latest_checkpoint_ref_json, result, resume) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    ).run(
      row.runId,
      row.agentId,
      row.turnNumber,
      row.status,
      row.startCp ?? null,
      row.latestCp ?? null,
      row.result ?? null,
      row.resume ?? null,
    );
  } finally {
    db.close();
  }
}

test("cursorSdkIndexDbPath resolves sha256 store and falls back to md5", (t) => {
  const homeDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-cursor-cp-"));
  t.after(() => NodeFS.rmSync(homeDir, { recursive: true, force: true }));

  const wsSha = "/home/user/work/repo-alpha";
  const shaDb = createCursorIndexDb(homeDir, wsSha, { hashAlgo: "sha256" });
  assert.equal(cursorSdkIndexDbPath(wsSha, { homeDir }), shaDb);

  const wsMd5 = "/home/user/work/repo-legacy";
  const md5Db = createCursorIndexDb(homeDir, wsMd5, { hashAlgo: "md5" });
  assert.equal(cursorSdkIndexDbPath(wsMd5, { homeDir }), md5Db);

  assert.equal(cursorSdkIndexDbPath("/home/user/work/missing", { homeDir }), null);
});

test("inspectCursorCompactionRun detects uncommitted summary when checkpoint did not advance", (t) => {
  const homeDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-cursor-cp-"));
  t.after(() => NodeFS.rmSync(homeDir, { recursive: true, force: true }));

  const workspaceRef = "/home/user/work/big-repo";
  const dbPath = createCursorIndexDb(homeDir, workspaceRef);
  const cp = JSON.stringify({ blobId: "b49fe76930ba001122334455" });
  insertRun(dbPath, {
    runId: "run-sum-1",
    agentId: "agent-1",
    turnNumber: 15,
    status: "FINISHED",
    startCp: cp,
    latestCp: cp,
    result: "# Summary\nWe investigated the bug and prepared a fix.",
    resume: JSON.stringify({ kind: "summarize" }),
  });

  // Lookup by exact runId.
  const exact = inspectCursorCompactionRun({
    workspaceRef,
    agentId: "agent-1",
    runId: "run-sum-1",
    homeDir,
  });
  assert.deepEqual(exact, {
    kind: "uncommitted",
    runId: "run-sum-1",
    summary: "# Summary\nWe investigated the bug and prepared a fix.",
    checkpointBlobId: "b49fe76930ba001122334455",
  });

  // Lookup without runId falls back to latest summarize run.
  const fallback = inspectCursorCompactionRun({
    workspaceRef,
    agentId: "agent-1",
    homeDir,
  });
  assert.deepEqual(fallback, exact);
});

test("inspectCursorCompactionRun detects committed compaction when checkpoint advanced", (t) => {
  const homeDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-cursor-cp-"));
  t.after(() => NodeFS.rmSync(homeDir, { recursive: true, force: true }));

  const workspaceRef = "/home/user/work/small-repo";
  const dbPath = createCursorIndexDb(homeDir, workspaceRef);
  insertRun(dbPath, {
    runId: "run-sum-ok",
    agentId: "agent-2",
    turnNumber: 7,
    status: "FINISHED",
    startCp: JSON.stringify({ blobId: "aaa111" }),
    latestCp: JSON.stringify({ blobId: "bbb222" }),
    result: "# Summary\nCompacted cleanly.",
    resume: JSON.stringify({ kind: "summarize" }),
  });

  const outcome = inspectCursorCompactionRun({
    workspaceRef,
    agentId: "agent-2",
    runId: "run-sum-ok",
    homeDir,
  });
  assert.deepEqual(outcome, {
    kind: "committed",
    runId: "run-sum-ok",
    checkpointBlobId: "bbb222",
  });
});

test("inspectCursorCompactionRun ignores unfinished runs or empty summaries", (t) => {
  const homeDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-cursor-cp-"));
  t.after(() => NodeFS.rmSync(homeDir, { recursive: true, force: true }));

  const workspaceRef = "/home/user/work/edge-repo";
  const dbPath = createCursorIndexDb(homeDir, workspaceRef);
  const cp = JSON.stringify({ blobId: "ccc333" });
  insertRun(dbPath, {
    runId: "run-err",
    agentId: "agent-3",
    turnNumber: 2,
    status: "ERROR",
    startCp: cp,
    latestCp: cp,
    result: "# Summary",
    resume: JSON.stringify({ kind: "summarize" }),
  });
  insertRun(dbPath, {
    runId: "run-empty",
    agentId: "agent-3",
    turnNumber: 3,
    status: "FINISHED",
    startCp: cp,
    latestCp: cp,
    result: "   ",
    resume: JSON.stringify({ kind: "summarize" }),
  });

  assert.equal(
    inspectCursorCompactionRun({ workspaceRef, agentId: "agent-3", runId: "run-err", homeDir }),
    null,
  );
  assert.equal(
    inspectCursorCompactionRun({ workspaceRef, agentId: "agent-3", runId: "run-empty", homeDir }),
    null,
  );
});

test("inspectCursorCompactionRun does not return a stale summarize run after newer normal turns or explicit runId miss", (t) => {
  const homeDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-cursor-cp-"));
  t.after(() => NodeFS.rmSync(homeDir, { recursive: true, force: true }));

  const workspaceRef = "/home/user/work/stale-repo";
  const dbPath = createCursorIndexDb(homeDir, workspaceRef);
  const cp = JSON.stringify({ blobId: "old111" });
  insertRun(dbPath, {
    runId: "run-old-sum",
    agentId: "agent-4",
    turnNumber: 5,
    status: "FINISHED",
    startCp: cp,
    latestCp: cp,
    result: "# Old summary from turn 5",
    resume: JSON.stringify({ kind: "summarize" }),
  });
  insertRun(dbPath, {
    runId: "run-normal-6",
    agentId: "agent-4",
    turnNumber: 6,
    status: "FINISHED",
    startCp: cp,
    latestCp: JSON.stringify({ blobId: "new222" }),
    result: "normal turn response",
    resume: null,
  });

  // Explicit runId miss must never fall back to turn 5's old summarize run.
  assert.equal(
    inspectCursorCompactionRun({ workspaceRef, agentId: "agent-4", runId: "run-missing-36", homeDir }),
    null,
  );
  // Missing runId must only consider the single latest turn (turn 6, which is not a summarize run).
  assert.equal(
    inspectCursorCompactionRun({ workspaceRef, agentId: "agent-4", runId: null, homeDir }),
    null,
  );
});
