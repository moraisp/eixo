// Bridge-level regression tests for file rollback preflight and history preservation.
// All providers are scripted and all file changes are isolated in temporary directories.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import test, { type TestContext } from "node:test";

import { DEFAULT_MAX_FILE_BYTES } from "../src/fileRollback.ts";
import { BridgeFixture, FakeHarness, until } from "./fakeDriver.ts";

function initGit(cwd: string): void {
  execFileSync("git", ["init", "-q"], { cwd });
  execFileSync("git", ["config", "user.name", "Test"], { cwd });
  execFileSync("git", ["config", "user.email", "test@example.com"], { cwd });
}

function makeFixture(t: TestContext, opts: { readonly git?: boolean } = {}) {
  const harness = new FakeHarness("fake");
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const cwd = NodePath.join(fx.root, "workspace");
  NodeFS.mkdirSync(cwd, { recursive: true });
  if (opts.git) initGit(cwd);
  return { harness, fx, bridge: fx.bridge, cwd };
}

for (const gitMode of [true, false]) {
  test(`bridge rollback refuses renamed oversized pre-turn file without mutating conversation (git=${gitMode})`, async (t) => {
    const { harness, fx, bridge, cwd } = makeFixture(t, { git: gitMode });
    const original = NodePath.join(cwd, "original.bin");
    const moved = NodePath.join(cwd, "moved.bin");
    NodeFS.writeFileSync(original, "pre-existing data");
    NodeFS.truncateSync(original, DEFAULT_MAX_FILE_BYTES + 1);

    const { sessionId } = await bridge.createSession({ driver: harness.kind, cwd });
    await fx.turn(harness, sessionId, "first turn", { uiTurn: 1 });

    // Rename the skipped oversized file during/after the turn.
    NodeFS.renameSync(original, moved);

    const res = await bridge.rewindSession({
      sessionId,
      turns: 1,
      totalVisibleTurns: 1,
      rollbackFiles: true,
    });
    assert.equal(res.ok, false, "unsafe destructive rollback must fail preflight");
    assert.equal(res.filesOk, false);
    assert.match(res.message ?? "", /skipped/i);
    assert.equal(harness.rollbacks.length, 0, "conversation must not be rewound when preflight fails");
    assert.equal(harness.closed, 0, "session runtime must not be closed/reseeded when preflight fails");
    assert.ok(
      NodeFS.existsSync(moved) && NodeFS.statSync(moved).size === DEFAULT_MAX_FILE_BYTES + 1,
      "the renamed oversized file must remain intact",
    );
  });

  test(`bridge rollback refuses oversized pre-turn file renamed over existing snapshotted file without mutating conversation (git=${gitMode})`, async (t) => {
    const { harness, fx, bridge, cwd } = makeFixture(t, { git: gitMode });
    const dest = NodePath.join(cwd, "existing.txt");
    NodeFS.writeFileSync(dest, "original destination\n");
    if (gitMode) {
      execFileSync("git", ["add", "existing.txt"], { cwd });
      execFileSync("git", ["commit", "-q", "-m", "init"], { cwd });
    }
    const original = NodePath.join(cwd, "original.bin");
    NodeFS.writeFileSync(original, "pre-existing oversized data");
    NodeFS.truncateSync(original, DEFAULT_MAX_FILE_BYTES + 1);

    const { sessionId } = await bridge.createSession({ driver: harness.kind, cwd });
    await fx.turn(harness, sessionId, "first turn", { uiTurn: 1 });

    // Rename the skipped oversized file over the existing tracked/snapshotted file (no deletion candidate).
    NodeFS.renameSync(original, dest);

    const res = await bridge.rewindSession({
      sessionId,
      turns: 1,
      totalVisibleTurns: 1,
      rollbackFiles: true,
    });
    assert.equal(res.ok, false, "preflight must refuse before overwriting destination holding oversized file");
    assert.equal(res.filesOk, false);
    assert.match(res.message ?? "", /missing or replaced/i);
    assert.equal(harness.rollbacks.length, 0, "conversation must not be rewound when preflight fails");
    assert.equal(harness.closed, 0, "session runtime must not be closed/reseeded when preflight fails");
    assert.equal(
      NodeFS.statSync(dest).size,
      DEFAULT_MAX_FILE_BYTES + 1,
      "destination holding the only remaining copy of oversized file must remain intact",
    );
  });
}

test("bridge rollback refuses changed .git/info/exclude without mutating conversation or deleting ignored file", async (t) => {
  const { harness, fx, bridge, cwd } = makeFixture(t, { git: true });
  const exclude = NodePath.join(cwd, ".git", "info", "exclude");
  NodeFS.mkdirSync(NodePath.join(cwd, ".git", "info"), { recursive: true });
  NodeFS.writeFileSync(exclude, "local-config\n");
  const configPath = NodePath.join(cwd, "local-config");
  NodeFS.writeFileSync(configPath, "original");

  const { sessionId } = await bridge.createSession({ driver: harness.kind, cwd });
  await fx.turn(harness, sessionId, "first turn", { uiTurn: 1 });

  NodeFS.writeFileSync(exclude, "");

  const res = await bridge.rewindSession({
    sessionId,
    turns: 1,
    totalVisibleTurns: 1,
    rollbackFiles: true,
  });
  assert.equal(res.ok, false, "changed .git/info/exclude must fail preflight");
  assert.equal(res.filesOk, false);
  assert.match(res.message ?? "", /ignore\/exclude rules changed/i);
  assert.equal(harness.rollbacks.length, 0, "conversation must not be rewound when preflight fails");
  assert.equal(harness.closed, 0, "session runtime must not be closed/reseeded when preflight fails");
  assert.equal(NodeFS.readFileSync(configPath, "utf8"), "original");
});

test("bridge rollback with includeOutsideRepo preserves an outside-repo file modified after creation", async (t) => {
  const { harness, fx, bridge, cwd } = makeFixture(t, { git: true });
  NodeFS.writeFileSync(NodePath.join(cwd, "in.txt"), "v0\n");
  execFileSync("git", ["add", "."], { cwd });
  execFileSync("git", ["commit", "-q", "-m", "init"], { cwd });

  const outsidePath = NodePath.join(fx.root, "outside-created.txt");
  const { sessionId } = await bridge.createSession({ driver: harness.kind, cwd });

  await bridge.startTurn({ sessionId, text: "create outside", uiTurn: 1 });
  const threadId = harness.runtime.active!.input.threadId;
  NodeFS.writeFileSync(NodePath.join(cwd, "in.txt"), "v1\n");
  NodeFS.writeFileSync(outsidePath, "agent created\n");
  await harness.runtime.emit({
    type: "turn_item.updated",
    threadId,
    turnItem: {
      id: "fc-create-out",
      threadId,
      type: "file_change",
      status: "completed",
      fileName: outsidePath,
      operation: "create",
    },
  });
  await harness.runtime.finish("completed");
  await until("turn 1 done", () => fx.of("turn.completed").length === 1);

  // User independently edits the created outside-repo file before rolling back.
  NodeFS.writeFileSync(outsidePath, "agent created\nuser independent edit\n");

  const res = await bridge.rewindSession({
    sessionId,
    turns: 1,
    totalVisibleTurns: 1,
    rollbackFiles: true,
    includeOutsideRepo: true,
  });
  assert.equal(res.ok, true);
  assert.equal(res.filesOk, false, "skipped outside-repo file must report incomplete file rollback");
  assert.equal(NodeFS.readFileSync(NodePath.join(cwd, "in.txt"), "utf8"), "v0\n", "workspace file still restored");
  assert.equal(
    NodeFS.readFileSync(outsidePath, "utf8"),
    "agent created\nuser independent edit\n",
    "independently edited outside-repo file must be preserved",
  );
  assert.match(res.message ?? "", /^Warning: incomplete file rollback/i);
});

test("bridge rollback succeeds normally for ordinary workspace edits and creations", async (t) => {
  const { harness, fx, bridge, cwd } = makeFixture(t, { git: true });
  NodeFS.writeFileSync(NodePath.join(cwd, "app.txt"), "v0\n");
  execFileSync("git", ["add", "."], { cwd });
  execFileSync("git", ["commit", "-q", "-m", "init"], { cwd });

  const { sessionId } = await bridge.createSession({ driver: harness.kind, cwd });
  await fx.turn(harness, sessionId, "edit app", { uiTurn: 1 });
  NodeFS.writeFileSync(NodePath.join(cwd, "app.txt"), "v1\n");
  NodeFS.writeFileSync(NodePath.join(cwd, "created.txt"), "temp\n");

  const res = await bridge.rewindSession({
    sessionId,
    turns: 1,
    totalVisibleTurns: 1,
    rollbackFiles: true,
  });
  assert.equal(res.ok, true);
  assert.equal(res.filesOk, true);
  assert.equal(NodeFS.readFileSync(NodePath.join(cwd, "app.txt"), "utf8"), "v0\n");
  assert.equal(NodeFS.existsSync(NodePath.join(cwd, "created.txt")), false);
});
