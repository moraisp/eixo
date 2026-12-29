import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import {
  DEFAULT_MAX_FILE_BYTES,
  DEFAULT_MAX_SESSION_ENTRIES,
  DEFAULT_MAX_TURN_ENTRIES,
  SessionFileRollbackStore,
  claudeEditPathsFromToolInput,
  invertExactReplace,
  invertUnifiedDiff,
  parseGitStatusPorcelainZ,
} from "../src/fileRollback.ts";

function makeTempDir(t: test.TestContext, prefix: string): string {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), prefix));
  t.after(() => NodeFS.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function git(cwd: string, ...args: Array<string>): string {
  return execFileSync("git", args, {
    cwd,
    encoding: "utf8",
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Test",
      GIT_AUTHOR_EMAIL: "test@example.com",
      GIT_COMMITTER_NAME: "Test",
      GIT_COMMITTER_EMAIL: "test@example.com",
    },
  });
}

function initGitRepo(t: test.TestContext): string {
  const dir = makeTempDir(t, "eixo-rb-git-");
  git(dir, "init", "-q");
  git(dir, "config", "user.name", "Test");
  git(dir, "config", "user.email", "test@example.com");
  return dir;
}

test("git repo: restores modified, deleted, uncommitted pre-turn, untracked, and removes created files while preserving unrelated & ignored files", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, ".gitignore"), ".env\n");
  NodeFS.writeFileSync(NodePath.join(repo, "clean.txt"), "clean-head\n");
  NodeFS.writeFileSync(NodePath.join(repo, "dirty.txt"), "dirty-head\n");
  NodeFS.writeFileSync(NodePath.join(repo, "deleted-in-turn.sh"), "#!/bin/sh\necho hi\n", { mode: 0o755 });
  NodeFS.writeFileSync(NodePath.join(repo, "pre-deleted.txt"), "was-in-head\n");
  NodeFS.writeFileSync(NodePath.join(repo, "unrelated-clean.txt"), "stay-clean\n");
  NodeFS.writeFileSync(NodePath.join(repo, "unrelated-dirty.txt"), "head-val\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "initial");

  // Uncommitted pre-turn state before Turn 1:
  NodeFS.writeFileSync(NodePath.join(repo, "dirty.txt"), "uncommitted-pre-turn\n");
  NodeFS.unlinkSync(NodePath.join(repo, "pre-deleted.txt"));
  NodeFS.writeFileSync(NodePath.join(repo, "pre-untracked.txt"), "my-untracked-draft\n");
  NodeFS.writeFileSync(NodePath.join(repo, "unrelated-dirty.txt"), "my-unrelated-draft\n");
  NodeFS.writeFileSync(NodePath.join(repo, ".env"), "SECRET=keep\n");

  const unrelatedMtimeBefore = NodeFS.statSync(NodePath.join(repo, "unrelated-dirty.txt")).mtimeMs;

  const store = new SessionFileRollbackStore(repo);
  const snap = await store.captureBeforeTurn(1);
  assert.equal(snap.mode, "git");
  assert.ok(snap.headCommit);

  // Turn 1 changes:
  NodeFS.writeFileSync(NodePath.join(repo, "clean.txt"), "agent-modified\n");
  NodeFS.writeFileSync(NodePath.join(repo, "dirty.txt"), "agent-overwrote-draft\n");
  NodeFS.unlinkSync(NodePath.join(repo, "deleted-in-turn.sh"));
  NodeFS.writeFileSync(NodePath.join(repo, "pre-deleted.txt"), "agent-recreated\n");
  NodeFS.writeFileSync(NodePath.join(repo, "pre-untracked.txt"), "agent-changed-untracked\n");
  NodeFS.mkdirSync(NodePath.join(repo, "nested", "sub"), { recursive: true });
  NodeFS.writeFileSync(NodePath.join(repo, "nested", "sub", "created.txt"), "brand-new\n");

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true, res.message);
  assert.equal(res.errors.length, 0);

  // Verify every single file matches pre-turn state:
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "clean.txt"), "utf8"), "clean-head\n");
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "dirty.txt"), "utf8"), "uncommitted-pre-turn\n");
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "deleted-in-turn.sh"), "utf8"), "#!/bin/sh\necho hi\n");
  assert.equal(NodeFS.statSync(NodePath.join(repo, "deleted-in-turn.sh")).mode & 0o111, 0o111, "executable bit preserved");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "pre-deleted.txt")), false, "pre-deleted file stays deleted");
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "pre-untracked.txt"), "utf8"), "my-untracked-draft\n");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "nested", "sub", "created.txt")), false);
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "nested")), false, "empty created dirs cleaned up");

  // Unrelated & ignored files preserved without rewriting:
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "unrelated-clean.txt"), "utf8"), "stay-clean\n");
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "unrelated-dirty.txt"), "utf8"), "my-unrelated-draft\n");
  assert.equal(NodeFS.statSync(NodePath.join(repo, "unrelated-dirty.txt")).mtimeMs, unrelatedMtimeBefore);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, ".env"), "utf8"), "SECRET=keep\n");
  assert.equal(store.blobBytes, 0, "blobs reclaimed after rollback prunes turn 1");
});

test("git repo: multi-turn rollback restores exact turn boundary", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "a.txt"), "v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "v0");

  const store = new SessionFileRollbackStore(repo);

  // Turn 1
  await store.captureBeforeTurn(1);
  NodeFS.writeFileSync(NodePath.join(repo, "a.txt"), "v1\n");
  NodeFS.writeFileSync(NodePath.join(repo, "f1.txt"), "turn1\n");

  // Turn 2
  await store.captureBeforeTurn(2);
  NodeFS.writeFileSync(NodePath.join(repo, "a.txt"), "v2\n");
  NodeFS.writeFileSync(NodePath.join(repo, "f2.txt"), "turn2\n");

  // Roll back to before Turn 2 (keeps Turn 1)
  const r2 = await store.rollbackToBeforeTurn(2);
  assert.equal(r2.ok, true);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "a.txt"), "utf8"), "v1\n");
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "f1.txt"), "utf8"), "turn1\n");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "f2.txt")), false);

  // Now roll back to before Turn 1
  const r1 = await store.rollbackToBeforeTurn(1);
  assert.equal(r1.ok, true);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "a.txt"), "utf8"), "v0\n");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "f1.txt")), false);
});

test("git repo: handles unborn repository and git commit during turn without git reset", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "pre.txt"), "before\n");

  const store = new SessionFileRollbackStore(repo);
  const snap = await store.captureBeforeTurn(1);
  assert.equal(snap.mode, "git");
  assert.equal(snap.headCommit, null);

  // Agent creates a file, modifies pre.txt, and commits!
  NodeFS.writeFileSync(NodePath.join(repo, "pre.txt"), "committed-edit\n");
  NodeFS.writeFileSync(NodePath.join(repo, "added.txt"), "committed-new\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "agent commit");
  const headAfterCommit = git(repo, "rev-parse", "HEAD").trim();

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true);
  assert.equal(res.headMoved, true);
  assert.match(res.message, /without git reset/i);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "pre.txt"), "utf8"), "before\n");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "added.txt")), false);
  // HEAD was NOT reset
  assert.equal(git(repo, "rev-parse", "HEAD").trim(), headAfterCommit);
});

test("git repo: symlink safety — never writes through symlink replacing a regular file", async (t) => {
  const repo = initGitRepo(t);
  const outsideTarget = NodePath.join(makeTempDir(t, "eixo-rb-sym-"), "victim.txt");
  NodeFS.writeFileSync(outsideTarget, "victim-original\n");

  NodeFS.writeFileSync(NodePath.join(repo, "a.txt"), "repo-original\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // Replace a.txt with a symlink pointing outside the repo
  NodeFS.unlinkSync(NodePath.join(repo, "a.txt"));
  NodeFS.symlinkSync(outsideTarget, NodePath.join(repo, "a.txt"));

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true);
  assert.equal(NodeFS.lstatSync(NodePath.join(repo, "a.txt")).isFile(), true);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "a.txt"), "utf8"), "repo-original\n");
  assert.equal(NodeFS.readFileSync(outsideTarget, "utf8"), "victim-original\n", "outside target untouched");
});

test("git repo: oversized dirty file is skipped and reported, not deleted", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "init.txt"), "x\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  NodeFS.writeFileSync(NodePath.join(repo, "huge.bin"), Buffer.alloc(512, 0x41));
  const store = new SessionFileRollbackStore(repo, { maxFileBytes: 128 });
  await store.captureBeforeTurn(1);

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, false, "skipped oversized file marks rollback incomplete");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "huge.bin")), true);
  assert.ok(res.skipped.some((s) => s.includes("huge.bin")));
  assert.match(res.message, /^Warning: incomplete file rollback — skipped 1 file: huge\.bin/);
  assert.doesNotMatch(res.message, /No file changes/i);
});

test("non-git workspace: captures and restores modifications, creations, deletions, and enforces bounds", async (t) => {
  const dir = makeTempDir(t, "eixo-rb-nongit-");
  NodeFS.writeFileSync(NodePath.join(dir, "keep.txt"), "orig\n");
  NodeFS.writeFileSync(NodePath.join(dir, "del.txt"), "to-delete\n");

  const store = new SessionFileRollbackStore(dir, { maxNonGitFiles: 10 });
  const snap = await store.captureBeforeTurn(1);
  assert.equal(snap.mode, "nongit");

  NodeFS.writeFileSync(NodePath.join(dir, "keep.txt"), "changed\n");
  NodeFS.unlinkSync(NodePath.join(dir, "del.txt"));
  NodeFS.mkdirSync(NodePath.join(dir, "newdir"));
  NodeFS.writeFileSync(NodePath.join(dir, "newdir", "created.txt"), "new\n");

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true);
  assert.equal(NodeFS.readFileSync(NodePath.join(dir, "keep.txt"), "utf8"), "orig\n");
  assert.equal(NodeFS.readFileSync(NodePath.join(dir, "del.txt"), "utf8"), "to-delete\n");
  assert.equal(NodeFS.existsSync(NodePath.join(dir, "newdir")), false);

  // Exceeding maxNonGitFiles fails preflight honestly (no false success)
  const boundedStore = new SessionFileRollbackStore(dir, { maxNonGitFiles: 1 });
  const boundedSnap = await boundedStore.captureBeforeTurn(1);
  assert.equal(boundedSnap.mode, "unavailable");
  const pre = await boundedStore.preflightRollback(1);
  assert.equal(pre.ok, false);
  assert.match(pre.message ?? "", /exceeds safe snapshot limit/i);
});

test("non-git safety guard: refuses full capture on home directory and root", async () => {
  const homeStore = new SessionFileRollbackStore(NodeOS.homedir());
  const homeSnap = await homeStore.captureBeforeTurn(1);
  assert.equal(homeSnap.mode, "unavailable");
  assert.match(homeSnap.unavailableReason ?? "", /home directory/i);

  const rootStore = new SessionFileRollbackStore("/");
  const rootSnap = await rootStore.captureBeforeTurn(1);
  assert.equal(rootSnap.mode, "unavailable");
  assert.match(rootSnap.unavailableReason ?? "", /filesystem root/i);
});

test("outside-repo rollback: gated behind includeOutsideRepo, supports pre-edit snapshots, inverse edits, and reports unrecoverable", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "in.txt"), "in-v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const outsideDir = makeTempDir(t, "eixo-rb-outside-");
  const preSnapFile = NodePath.join(outsideDir, "pre-snap.txt");
  const invReplaceFile = NodePath.join(outsideDir, "inv-replace.txt");
  const invDiffFile = NodePath.join(outsideDir, "inv-diff.txt");
  const invCreateFile = NodePath.join(outsideDir, "inv-created.txt");
  const unrecoverableFile = NodePath.join(outsideDir, "unrec.txt");

  NodeFS.writeFileSync(preSnapFile, "pre-original\n");
  NodeFS.writeFileSync(invReplaceFile, "hello world\n");
  NodeFS.writeFileSync(invDiffFile, "line1\nline2\nline3\n");
  NodeFS.writeFileSync(unrecoverableFile, "before-unrec\n");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // 1. Pre-edit hook captures preSnapFile before edit, then completed file_change confirms post-edit state
  store.recordPreEditPaths(1, [preSnapFile]);
  NodeFS.writeFileSync(preSnapFile, "pre-modified\n");
  store.recordObservedFileChange(1, {
    id: "item-0",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: preSnapFile,
    operation: "modify",
  } as any);

  // 2. Inverse replace via file_change item
  NodeFS.writeFileSync(invReplaceFile, "hello universe\n");
  store.recordObservedFileChange(1, {
    id: "item-1",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: invReplaceFile,
    oldStr: "world",
    newStr: "universe",
  } as any);

  // 3. Inverse unified diff via file_change item
  NodeFS.writeFileSync(invDiffFile, "line1\nLINE_TWO\nline3\n");
  store.recordObservedFileChange(1, {
    id: "item-2",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: invDiffFile,
    diffStr: "@@ -1,3 +1,3 @@\n line1\n-line2\n+LINE_TWO\n line3\n",
  } as any);

  // 4. Inverse create via file_change item
  NodeFS.writeFileSync(invCreateFile, "created outside\n");
  store.recordObservedFileChange(1, {
    id: "item-3",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: invCreateFile,
    operation: "create",
  } as any);

  // 5. Unrecoverable delete outside repo (no pre-edit snapshot)
  NodeFS.unlinkSync(unrecoverableFile);
  store.recordObservedFileChange(1, {
    id: "item-4",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: unrecoverableFile,
    operation: "delete",
  } as any);

  // First test with includeOutsideRepo: false (on a second store or capture before)
  // Actually let's test includeOutsideRepo: true here and includeOutsideRepo: false in next test!
  const res = await store.rollbackToBeforeTurn(1, { includeOutsideRepo: true });
  assert.equal(res.ok, false, "unrecoverable outside file marks rollback incomplete");
  assert.equal(NodeFS.readFileSync(preSnapFile, "utf8"), "pre-original\n");
  assert.equal(NodeFS.readFileSync(invReplaceFile, "utf8"), "hello world\n");
  assert.equal(NodeFS.readFileSync(invDiffFile, "utf8"), "line1\nline2\nline3\n");
  assert.equal(NodeFS.existsSync(invCreateFile), false);
  assert.equal(res.outsideRestored, 3);
  assert.equal(res.outsideRemoved, 1);
  assert.equal(res.skipped.length, 1);
  assert.match(res.skipped[0]!, /deleted outside the repository/i);
  assert.match(res.message, /outside repo/i);
  assert.match(res.message, /^Warning: incomplete file rollback — skipped 1 file/i);
});

test("outside-repo rollback: default includeOutsideRepo=false leaves outside files untouched", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "in.txt"), "v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const outsideFile = NodePath.join(makeTempDir(t, "eixo-rb-out-off-"), "note.txt");
  NodeFS.writeFileSync(outsideFile, "before\n");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);
  store.recordPreEditPaths(1, [outsideFile]);
  NodeFS.writeFileSync(outsideFile, "after\n");
  NodeFS.writeFileSync(NodePath.join(repo, "in.txt"), "v1\n");

  const res = await store.rollbackToBeforeTurn(1, { includeOutsideRepo: false });
  assert.equal(res.ok, true);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "in.txt"), "utf8"), "v0\n");
  assert.equal(NodeFS.readFileSync(outsideFile, "utf8"), "after\n", "outside file must stay untouched");
  assert.match(res.message, /1 outside-repo file left untouched/i);
});

test("helpers: parseGitStatusPorcelainZ, invertExactReplace, invertUnifiedDiff, claudeEditPathsFromToolInput", () => {
  const parsed = parseGitStatusPorcelainZ(" M a b.txt\0R  new name.txt\0old name.txt\0?? untracked.txt\0");
  assert.deepEqual([...parsed].sort(), ["a b.txt", "new name.txt", "old name.txt", "untracked.txt"]);

  assert.equal(invertExactReplace("foo bar baz", "old", "bar"), "foo old baz");
  assert.equal(invertExactReplace("bar bar", "old", "bar"), null, "ambiguous replace refused");
  assert.equal(invertExactReplace("foo", "old", "missing"), null);

  assert.equal(
    invertUnifiedDiff("a\nB\nc\n", "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"),
    "a\nb\nc\n",
  );
  assert.equal(
    invertUnifiedDiff("a\nCHANGED\nc\n", "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"),
    null,
    "mismatched diff refused",
  );

  assert.deepEqual(claudeEditPathsFromToolInput("Write", { file_path: "/tmp/a.txt" }), ["/tmp/a.txt"]);
  assert.deepEqual(claudeEditPathsFromToolInput("Read", { file_path: "/tmp/a.txt" }), []);
});

test("safety: never recursively removes conflicting directories and reports error", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "item.txt"), "orig\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // Replace regular file with a directory containing user data
  NodeFS.unlinkSync(NodePath.join(repo, "item.txt"));
  NodeFS.mkdirSync(NodePath.join(repo, "item.txt"));
  NodeFS.writeFileSync(NodePath.join(repo, "item.txt", "precious.txt"), "keep-me\n");

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, false);
  assert.ok(res.errors.some((e) => /conflicting directory/i.test(e)));
  assert.match(res.message, /^Warning:/);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "item.txt", "precious.txt"), "utf8"), "keep-me\n");
});

test("safety: atomic regular file write preserves hardlinks", async (t) => {
  const repo = initGitRepo(t);
  const filePath = NodePath.join(repo, "a.txt");
  const hardlinkPath = NodePath.join(makeTempDir(t, "eixo-rb-hl-"), "a-link.txt");
  NodeFS.writeFileSync(filePath, "v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // Modify a.txt and create a hardlink to its modified inode
  NodeFS.writeFileSync(filePath, "v1\n");
  NodeFS.linkSync(filePath, hardlinkPath);

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true);
  assert.equal(NodeFS.readFileSync(filePath, "utf8"), "v0\n");
  assert.equal(NodeFS.readFileSync(hardlinkPath, "utf8"), "v1\n", "hardlink target must not be mutated in place");
  assert.notEqual(NodeFS.statSync(filePath).ino, NodeFS.statSync(hardlinkPath).ino);
});

test("safety: refuses to write through symlink ancestor inside workspace", async (t) => {
  const repo = initGitRepo(t);
  const outsideDir = makeTempDir(t, "eixo-rb-symanc-");
  NodeFS.mkdirSync(NodePath.join(repo, "sub"));
  NodeFS.writeFileSync(NodePath.join(repo, "sub", "f.txt"), "orig\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // Swap `sub` directory for a symlink pointing outside the repo
  NodeFS.rmSync(NodePath.join(repo, "sub"), { recursive: true, force: true });
  NodeFS.symlinkSync(outsideDir, NodePath.join(repo, "sub"));

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, false);
  assert.ok(res.errors.some((e) => /symlink ancestor/i.test(e)));
  assert.equal(NodeFS.existsSync(NodePath.join(outsideDir, "f.txt")), false, "must not write outside via symlink ancestor");
});

test("safety: root identity swap fails preflight closed", async (t) => {
  const parent = makeTempDir(t, "eixo-rb-rootid-");
  const dir = NodePath.join(parent, "ws");
  NodeFS.mkdirSync(dir);
  NodeFS.writeFileSync(NodePath.join(dir, "a.txt"), "v0\n");

  const store = new SessionFileRollbackStore(dir);
  await store.captureBeforeTurn(1);

  // Swap the workspace directory with a brand-new directory (new inode)
  NodeFS.renameSync(dir, NodePath.join(parent, "ws-old"));
  NodeFS.mkdirSync(dir);
  NodeFS.writeFileSync(NodePath.join(dir, "a.txt"), "v1\n");

  const pre = await store.preflightRollback(1);
  assert.equal(pre.ok, false);
  assert.match(pre.message ?? "", /identity changed/i);
});

test("git repo: changed .gitignore does not delete previously ignored files", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, ".gitignore"), ".env\nignored_dir/\n");
  NodeFS.writeFileSync(NodePath.join(repo, "app.txt"), "v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  // Pre-existing ignored files before Turn 1
  NodeFS.writeFileSync(NodePath.join(repo, ".env"), "SECRET=precious\n");
  NodeFS.mkdirSync(NodePath.join(repo, "ignored_dir"));
  NodeFS.writeFileSync(NodePath.join(repo, "ignored_dir", "cache.dat"), "keep-cache\n");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // Turn 1 removes `.env` and `ignored_dir/` from `.gitignore` and creates a genuinely new file
  NodeFS.writeFileSync(NodePath.join(repo, ".gitignore"), "");
  NodeFS.writeFileSync(NodePath.join(repo, "created.txt"), "delete-me\n");

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true, res.message);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, ".gitignore"), "utf8"), ".env\nignored_dir/\n");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "created.txt")), false, "genuinely created file removed");
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, ".env"), "utf8"), "SECRET=precious\n", "previously ignored .env preserved");
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "ignored_dir", "cache.dat"), "utf8"), "keep-cache\n", "previously ignored dir preserved");
});

test("git repo: handles literal pathspecs and committed renames", async (t) => {
  const repo = initGitRepo(t);
  const weird = "file[1]*.txt";
  NodeFS.writeFileSync(NodePath.join(repo, weird), "weird-v0\n");
  NodeFS.writeFileSync(NodePath.join(repo, "old-name.txt"), "renamed-content\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  NodeFS.writeFileSync(NodePath.join(repo, weird), "weird-v1\n");
  git(repo, "mv", "old-name.txt", "new-name.txt");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "rename and edit");

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true, res.message);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, weird), "utf8"), "weird-v0\n");
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "old-name.txt"), "utf8"), "renamed-content\n");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "new-name.txt")), false);
});

test("git repo: fails closed on corrupt git HEAD instead of treating as unborn", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "a.txt"), "v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  // Corrupt .git/HEAD so rev-parse and symbolic-ref both fail
  NodeFS.writeFileSync(NodePath.join(repo, ".git", "HEAD"), "not-a-valid-head\n");

  const store = new SessionFileRollbackStore(repo);
  const snap = await store.captureBeforeTurn(1);
  assert.equal(snap.mode, "unavailable");
  const pre = await store.preflightRollback(1);
  assert.equal(pre.ok, false);
});

test("non-git workspace: unreadable subdirectory fails capture closed", async (t) => {
  if (process.getuid?.() === 0) return; // root ignores chmod 0o000
  const dir = makeTempDir(t, "eixo-rb-unreadable-");
  const locked = NodePath.join(dir, "secret");
  NodeFS.mkdirSync(locked);
  NodeFS.writeFileSync(NodePath.join(locked, "x.txt"), "x\n");
  NodeFS.chmodSync(locked, 0o000);
  try {
    const store = new SessionFileRollbackStore(dir);
    const snap = await store.captureBeforeTurn(1);
    assert.equal(snap.mode, "unavailable");
    assert.match(snap.unavailableReason ?? "", /Could not read workspace directory/i);
  } finally {
    NodeFS.chmodSync(locked, 0o700);
  }
});

test("outside-repo: staged/denied edit is never restored, ambiguous chain makes no partial write, and per-turn budget is enforced", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "in.txt"), "v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const outDir = makeTempDir(t, "eixo-rb-out-risk-");
  const deniedFile = NodePath.join(outDir, "denied.txt");
  const partialFile = NodePath.join(outDir, "partial.txt");
  const budgetFile = NodePath.join(outDir, "budget.txt");
  NodeFS.writeFileSync(deniedFile, "before-denied\n");
  NodeFS.writeFileSync(partialFile, "dup dup step2\n");
  NodeFS.writeFileSync(budgetFile, "small\n");

  const store = new SessionFileRollbackStore(repo, { maxTurnBytes: 64 });
  await store.captureBeforeTurn(1);

  // 1. Staged then discarded (denied) path — even if user edits it later, rollback must NOT touch it.
  store.stagePreEditPaths(1, [deniedFile]);
  store.discardStagedPreEditPaths(1, [deniedFile]);
  NodeFS.writeFileSync(deniedFile, "user-edited-after-deny\n");

  // 2. Two-step inverse chain where step 1 is ambiguous ("dup" appears twice) and step 2 is unique ("step2" -> "step1").
  // Must NOT apply step 2 partially!
  store.recordObservedFileChange(1, {
    id: "p1",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: partialFile,
    oldStr: "orig",
    newStr: "dup",
  } as any);
  store.recordObservedFileChange(1, {
    id: "p2",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: partialFile,
    oldStr: "step1",
    newStr: "step2",
  } as any);

  // 3. Inverse edit exceeding per-turn byte budget (64 bytes)
  store.recordObservedFileChange(1, {
    id: "b1",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: budgetFile,
    oldStr: "a".repeat(40),
    newStr: "b".repeat(40),
  } as any);

  const res = await store.rollbackToBeforeTurn(1, { includeOutsideRepo: true });
  assert.equal(res.ok, false, "skipped outside files mark rollback incomplete");
  assert.equal(NodeFS.readFileSync(deniedFile, "utf8"), "user-edited-after-deny\n", "denied path must not be restored");
  assert.equal(NodeFS.readFileSync(partialFile, "utf8"), "dup dup step2\n", "no partial inverse write on ambiguity");
  assert.ok(res.skipped.some((s) => s.includes(partialFile)));
  assert.ok(res.skipped.some((s) => s.includes(budgetFile) && /budget/i.test(s)));
  assert.match(res.message, /^Warning: incomplete file rollback — skipped 2 files/i);
  assert.doesNotMatch(res.message, /No file changes/i);
});

test("git repo: preexisting ignored file force-added/committed is never deleted, and captured ignored edit bytes are restored", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, ".gitignore"), ".env\nsecret.local\n");
  NodeFS.writeFileSync(NodePath.join(repo, "app.txt"), "v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  // Preexisting ignored files before Turn 1
  const envPath = NodePath.join(repo, ".env");
  const secretPath = NodePath.join(repo, "secret.local");
  NodeFS.writeFileSync(envPath, "ORIGINAL_ENV=1\n");
  NodeFS.writeFileSync(secretPath, "KEEP_SECRET=1\n");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // Turn 1 edits .env (captured by pre-edit hook) and force-adds both .env and secret.local (and commits!)
  store.recordPreEditPaths(1, [envPath]);
  NodeFS.writeFileSync(envPath, "MODIFIED_ENV=2\n");
  NodeFS.writeFileSync(NodePath.join(repo, "genuinely-new.txt"), "remove-me\n");
  git(repo, "add", "-f", ".env", "secret.local");
  git(repo, "add", "genuinely-new.txt");
  git(repo, "commit", "-q", "-m", "force-add ignored files");

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true, res.message);
  assert.equal(NodeFS.readFileSync(envPath, "utf8"), "ORIGINAL_ENV=1\n", "captured ignored edit bytes restored");
  assert.equal(NodeFS.readFileSync(secretPath, "utf8"), "KEEP_SECRET=1\n", "force-added preexisting ignored file preserved");
  assert.equal(NodeFS.existsSync(NodePath.join(repo, "genuinely-new.txt")), false, "genuinely new file removed");
});

test("git repo: uncertain ignore-rule restore skips implicit deletions instead of risking ignored files", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, ".gitignore"), ".env\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");
  NodeFS.writeFileSync(NodePath.join(repo, ".env"), "KEEP=1\n");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // Replace .gitignore with a conflicting directory so .gitignore cannot be restored!
  NodeFS.unlinkSync(NodePath.join(repo, ".gitignore"));
  NodeFS.mkdirSync(NodePath.join(repo, ".gitignore"));
  NodeFS.writeFileSync(NodePath.join(repo, ".gitignore", "inside.txt"), "keep\n");

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, false);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, ".env"), "utf8"), "KEEP=1\n", "must not delete .env when .gitignore could not be restored");
  assert.ok(res.skipped.some((s) => s.includes(".env") && /ignore rules/i.test(s)));
});

test("git repo: preflight fails closed when nested .git is removed and git resolves to a parent repo", async (t) => {
  const parentRepo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(parentRepo, "parent.txt"), "p\n");
  git(parentRepo, "add", ".");
  git(parentRepo, "commit", "-q", "-m", "parent init");

  const nestedRepo = NodePath.join(parentRepo, "nested");
  NodeFS.mkdirSync(nestedRepo);
  git(nestedRepo, "init", "-q");
  git(nestedRepo, "config", "user.name", "Test");
  git(nestedRepo, "config", "user.email", "test@example.com");
  NodeFS.writeFileSync(NodePath.join(nestedRepo, "child.txt"), "c\n");
  git(nestedRepo, "add", ".");
  git(nestedRepo, "commit", "-q", "-m", "nested init");

  const store = new SessionFileRollbackStore(nestedRepo);
  const snap = await store.captureBeforeTurn(1);
  assert.equal(snap.mode, "git");
  assert.equal(snap.rootDir, NodeFS.realpathSync(nestedRepo));

  // Remove nested .git so git now resolves to parentRepo!
  NodeFS.rmSync(NodePath.join(nestedRepo, ".git"), { recursive: true, force: true });

  const pre = await store.preflightRollback(1);
  assert.equal(pre.ok, false);
  assert.match(pre.message ?? "", /git repository root changed/i);
});

test("git repo: mid-turn hook capture on tracked or newly created files never overrides target HEAD/snapshot (including when status ends clean)", async (t) => {
  const repo = initGitRepo(t);
  const trackedA = NodePath.join(repo, "a.txt");
  const trackedB = NodePath.join(repo, "b.txt");
  const trackedClean = NodePath.join(repo, "clean-end.txt");
  const newFile = NodePath.join(repo, "created-mid.txt");
  NodeFS.writeFileSync(trackedA, "head-a\n");
  NodeFS.writeFileSync(trackedB, "head-b\n");
  NodeFS.writeFileSync(trackedClean, "head-clean\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // 1. Shell modifies trackedA, then allowed edit tool captures mid-turn state of trackedA
  NodeFS.writeFileSync(trackedA, "shell-mid-a\n");
  store.recordPreEditPaths(1, [trackedA]);
  NodeFS.writeFileSync(trackedA, "tool-final-a\n");

  // 2. Shell deletes trackedB, then allowed edit tool captures `absent` mid-turn state of trackedB
  NodeFS.unlinkSync(trackedB);
  store.recordPreEditPaths(1, [trackedB]);
  NodeFS.writeFileSync(trackedB, "tool-recreated-b\n");

  // 3. Shell modifies trackedClean, allowed edit tool captures mid-turn state, then file is restored to HEAD so git status ends clean!
  NodeFS.writeFileSync(trackedClean, "shell-mid-clean\n");
  store.recordPreEditPaths(1, [trackedClean]);
  NodeFS.writeFileSync(trackedClean, "head-clean\n");

  // 4. Shell creates newFile, then allowed edit tool captures its mid-turn content
  NodeFS.writeFileSync(newFile, "shell-created\n");
  store.recordPreEditPaths(1, [newFile]);
  NodeFS.writeFileSync(newFile, "tool-edited-new\n");

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true, res.message);
  assert.equal(NodeFS.readFileSync(trackedA, "utf8"), "head-a\n", "trackedA must restore to HEAD, not mid-turn shell edit");
  assert.equal(NodeFS.readFileSync(trackedB, "utf8"), "head-b\n", "trackedB must restore to HEAD, not mid-turn deletion");
  assert.equal(NodeFS.readFileSync(trackedClean, "utf8"), "head-clean\n", "clean-at-end tracked file must stay at HEAD");
  assert.equal(NodeFS.existsSync(newFile), false, "newly created non-ignored file must be deleted, not restored from mid-turn hook");
});

test("git repo: two turns with intermediate commit never lets turn 2 hook capture override turn 1 HEAD", async (t) => {
  const repo = initGitRepo(t);
  const fileA = NodePath.join(repo, "a.txt");
  NodeFS.writeFileSync(fileA, "turn0-head\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const store = new SessionFileRollbackStore(repo);
  // Turn 1 modifies a.txt and commits
  await store.captureBeforeTurn(1);
  NodeFS.writeFileSync(fileA, "turn1-committed\n");
  git(repo, "add", "a.txt");
  git(repo, "commit", "-q", "-m", "turn 1 commit");

  // Turn 2 edits a.txt via allowed tool (clean at start of turn 2 -> captured in turn 2's ignoredInsideEdits)
  await store.captureBeforeTurn(2);
  store.recordPreEditPaths(2, [fileA]);
  NodeFS.writeFileSync(fileA, "turn2-edit\n");

  // Roll back both turns to before Turn 1
  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true, res.message);
  assert.equal(NodeFS.readFileSync(fileA, "utf8"), "turn0-head\n", "must restore turn 1 target HEAD, not turn 2 hook capture");
});

for (const gitMode of [true, false]) {
  test(`safety: rollback refuses deletion when an oversized pre-turn file was skipped and renamed (git=${gitMode})`, async (t) => {
    const dir = gitMode ? initGitRepo(t) : makeTempDir(t, "eixo-rb-oversized-nongit-");
    const store = new SessionFileRollbackStore(dir);
    const original = NodePath.join(dir, "original.bin");
    const moved = NodePath.join(dir, "moved.bin");
    NodeFS.writeFileSync(original, "pre-existing data");
    NodeFS.truncateSync(original, DEFAULT_MAX_FILE_BYTES + 1);

    const snapshot = await store.captureBeforeTurn(1);
    assert.equal(snapshot.mode, gitMode ? "git" : "nongit");

    NodeFS.renameSync(original, moved);

    const pre = await store.preflightRollback(1);
    assert.equal(pre.ok, false, "preflight must fail closed when skipped capture would trigger deletions");
    assert.match(pre.message ?? "", /skipped/i);

    const res = await store.rollbackToBeforeTurn(1);
    assert.equal(res.ok, false);
    assert.ok(
      [original, moved].some((p) => NodeFS.existsSync(p) && NodeFS.statSync(p).size === DEFAULT_MAX_FILE_BYTES + 1),
      "the only copy of the renamed oversized file must be preserved",
    );
  });

  test(`safety: rollback refuses when an oversized pre-turn file is renamed over an existing snapshotted file (git=${gitMode})`, async (t) => {
    const dir = gitMode ? initGitRepo(t) : makeTempDir(t, "eixo-rb-oversized-overwrite-nongit-");
    const trackedDest = NodePath.join(dir, "tracked.txt");
    const dirtyDest = NodePath.join(dir, "dirty.txt");
    NodeFS.writeFileSync(trackedDest, "tracked-original\n");
    NodeFS.writeFileSync(dirtyDest, "dirty-original\n");
    if (gitMode) {
      git(dir, "add", "tracked.txt");
      git(dir, "commit", "-q", "-m", "init");
    }

    const original = NodePath.join(dir, "original.bin");
    NodeFS.writeFileSync(original, "pre-existing oversized bytes");
    NodeFS.truncateSync(original, DEFAULT_MAX_FILE_BYTES + 1);

    const store = new SessionFileRollbackStore(dir);
    await store.captureBeforeTurn(1);

    // Rename oversized file directly over the clean tracked (or non-git snapshotted) destination: no deletion candidate!
    NodeFS.renameSync(original, trackedDest);

    const pre = await store.preflightRollback(1);
    assert.equal(pre.ok, false, "preflight must fail closed when skipped source is missing");
    assert.match(pre.message ?? "", /missing or replaced/i);

    const res = await store.rollbackToBeforeTurn(1);
    assert.equal(res.ok, false);
    assert.equal(
      NodeFS.statSync(trackedDest).size,
      DEFAULT_MAX_FILE_BYTES + 1,
      "destination holding the only remaining copy of oversized file must not be overwritten",
    );

    // Also cover when a small dummy file is written back at original.bin while oversized bytes live in dirtyDest
    NodeFS.renameSync(trackedDest, dirtyDest);
    NodeFS.writeFileSync(original, "small-replacement");

    const preReplaced = await store.preflightRollback(1);
    assert.equal(preReplaced.ok, false, "preflight must fail closed when skipped source is replaced");
    const resReplaced = await store.rollbackToBeforeTurn(1);
    assert.equal(resReplaced.ok, false);
    assert.equal(
      NodeFS.statSync(dirtyDest).size,
      DEFAULT_MAX_FILE_BYTES + 1,
      "dirty destination holding oversized file must not be overwritten",
    );
  });

  test(`safety: stationary skipped oversized file still allows ordinary rollback of other files (git=${gitMode})`, async (t) => {
    const dir = gitMode ? initGitRepo(t) : makeTempDir(t, "eixo-rb-stationary-nongit-");
    const appFile = NodePath.join(dir, "app.txt");
    NodeFS.writeFileSync(appFile, "v0\n");
    if (gitMode) {
      git(dir, "add", "app.txt");
      git(dir, "commit", "-q", "-m", "init");
    }

    const hugeFile = NodePath.join(dir, "huge.bin");
    NodeFS.writeFileSync(hugeFile, Buffer.alloc(512, 0x41));

    const store = new SessionFileRollbackStore(dir, { maxFileBytes: 128 });
    await store.captureBeforeTurn(1);

    // huge.bin stays stationary; app.txt is edited and created.txt is added
    NodeFS.writeFileSync(appFile, "v1\n");
    const createdFile = NodePath.join(dir, "created.txt");
    NodeFS.writeFileSync(createdFile, "temp\n");

    const pre = await store.preflightRollback(1);
    assert.equal(pre.ok, true, pre.message);

    const res = await store.rollbackToBeforeTurn(1);
    assert.equal(res.ok, false, "stationary skipped file still marks rollback incomplete");
    assert.equal(NodeFS.readFileSync(appFile, "utf8"), "v0\n");
    assert.equal(NodeFS.existsSync(createdFile), false);
    assert.equal(NodeFS.statSync(hugeFile).size, 512);
    assert.ok(res.skipped.some((s) => s.includes("huge.bin")));
  });
}

test("git repo: changed .git/info/exclude fails preflight closed and preserves previously ignored files", async (t) => {
  const repo = initGitRepo(t);
  const store = new SessionFileRollbackStore(repo);
  const exclude = NodePath.join(repo, ".git", "info", "exclude");
  NodeFS.mkdirSync(NodePath.join(repo, ".git", "info"), { recursive: true });
  NodeFS.writeFileSync(exclude, "local-config\n");
  const path = NodePath.join(repo, "local-config");
  NodeFS.writeFileSync(path, "original");

  const snapshot = await store.captureBeforeTurn(1);
  assert.equal(snapshot.mode, "git");
  assert.equal(snapshot.entries.has("local-config"), false);

  NodeFS.writeFileSync(exclude, "");

  const pre = await store.preflightRollback(1);
  assert.equal(pre.ok, false, "preflight must refuse implicit deletions after .git/info/exclude changed");
  assert.match(pre.message ?? "", /ignore\/exclude rules changed/i);

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, false);
  assert.ok(NodeFS.existsSync(path), "a previously ignored file must not be deleted");
  assert.equal(NodeFS.readFileSync(path, "utf8"), "original");
});

test("git repo: changed core.excludesfile fails preflight closed and preserves previously ignored files", async (t) => {
  const repo = initGitRepo(t);
  const excludesFile = NodePath.join(makeTempDir(t, "eixo-rb-excludes-"), "global-ignore");
  NodeFS.writeFileSync(excludesFile, "global-ignored.txt\n");
  git(repo, "config", "core.excludesfile", excludesFile);

  const ignoredPath = NodePath.join(repo, "global-ignored.txt");
  NodeFS.writeFileSync(ignoredPath, "keep-global-ignored");

  const store = new SessionFileRollbackStore(repo);
  const snapshot = await store.captureBeforeTurn(1);
  assert.equal(snapshot.mode, "git");
  assert.equal(snapshot.entries.has("global-ignored.txt"), false);

  NodeFS.writeFileSync(excludesFile, "");

  const pre = await store.preflightRollback(1);
  assert.equal(pre.ok, false);
  assert.match(pre.message ?? "", /ignore\/exclude rules changed/i);

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, false);
  assert.equal(NodeFS.readFileSync(ignoredPath, "utf8"), "keep-global-ignored");
});

test("git repo: changed .git/info/exclude still allows non-destructive restore of tracked files", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "tracked.txt"), "v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const exclude = NodePath.join(repo, ".git", "info", "exclude");
  NodeFS.mkdirSync(NodePath.join(repo, ".git", "info"), { recursive: true });
  NodeFS.writeFileSync(exclude, "*.tmp\n");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  NodeFS.writeFileSync(exclude, "*.tmp\n*.bak\n");
  NodeFS.writeFileSync(NodePath.join(repo, "tracked.txt"), "v1\n");

  const pre = await store.preflightRollback(1);
  assert.equal(pre.ok, true, pre.message);

  const res = await store.rollbackToBeforeTurn(1);
  assert.equal(res.ok, true, res.message);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "tracked.txt"), "utf8"), "v0\n");
});

test("outside-repo rollback: pre_snapshot skips when post-edit state is unobserved or independently modified", async (t) => {
  const repo = initGitRepo(t);
  const outDir = makeTempDir(t, "eixo-rb-out-post-");
  const unobservedPath = NodePath.join(outDir, "unobserved.txt");
  const modifiedAfterPath = NodePath.join(outDir, "modified-after.txt");
  const verifiedPath = NodePath.join(outDir, "verified.txt");

  NodeFS.writeFileSync(unobservedPath, "original");
  NodeFS.writeFileSync(modifiedAfterPath, "original");
  NodeFS.writeFileSync(verifiedPath, "original");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  // 1. Pre-edit snapshot without observed completed file_change (unverified post-edit state)
  store.recordPreEditPaths(1, [unobservedPath]);
  NodeFS.writeFileSync(unobservedPath, "agent");
  NodeFS.writeFileSync(unobservedPath, "later independent edit");

  // 2. Pre-edit snapshot WITH observed completed file_change, followed by an independent later edit
  store.recordPreEditPaths(1, [modifiedAfterPath]);
  NodeFS.writeFileSync(modifiedAfterPath, "agent");
  store.recordObservedFileChange(1, {
    id: "fc-mod-after",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: modifiedAfterPath,
    operation: "modify",
  } as any);
  NodeFS.writeFileSync(modifiedAfterPath, "later independent edit");

  // 3. Pre-edit snapshot WITH observed completed file_change and NO later edit -> safely restored
  store.recordPreEditPaths(1, [verifiedPath]);
  NodeFS.writeFileSync(verifiedPath, "agent");
  store.recordObservedFileChange(1, {
    id: "fc-verified",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: verifiedPath,
    operation: "modify",
  } as any);

  const res = await store.rollbackToBeforeTurn(1, { includeOutsideRepo: true });
  assert.equal(res.ok, false);
  assert.equal(NodeFS.readFileSync(unobservedPath, "utf8"), "later independent edit");
  assert.equal(NodeFS.readFileSync(modifiedAfterPath, "utf8"), "later independent edit");
  assert.equal(NodeFS.readFileSync(verifiedPath, "utf8"), "original");
  assert.equal(res.outsideRestored, 1);
  assert.equal(res.skipped.length, 2);
});

test("outside-repo rollback: inverse_created preserves a file modified independently after creation", async (t) => {
  const repo = initGitRepo(t);
  const outDir = makeTempDir(t, "eixo-rb-out-create-");
  const changedCreated = NodePath.join(outDir, "created-then-edited.txt");
  const untouchedCreated = NodePath.join(outDir, "created-untouched.txt");

  const store = new SessionFileRollbackStore(repo);
  await store.captureBeforeTurn(1);

  NodeFS.writeFileSync(changedCreated, "agent created\n");
  store.recordObservedFileChange(1, {
    id: "fc-create-1",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: changedCreated,
    operation: "create",
  } as any);
  // Independent later edit after agent created the file
  NodeFS.writeFileSync(changedCreated, "agent created\nuser added important notes\n");

  NodeFS.writeFileSync(untouchedCreated, "agent untouched\n");
  store.recordObservedFileChange(1, {
    id: "fc-create-2",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: untouchedCreated,
    operation: "create",
  } as any);

  const res = await store.rollbackToBeforeTurn(1, { includeOutsideRepo: true });
  assert.equal(res.ok, false);
  assert.equal(
    NodeFS.readFileSync(changedCreated, "utf8"),
    "agent created\nuser added important notes\n",
    "independently modified created file must not be deleted",
  );
  assert.equal(NodeFS.existsSync(untouchedCreated), false, "untouched created file is removed");
  assert.equal(res.outsideRemoved, 1);
  assert.equal(res.skipped.length, 1);
  assert.ok(res.skipped[0]!.includes(changedCreated));
});

test("metadata budget: evicts oldest snapshots when maxSessionEntries is exceeded and keeps newest turns restorable", async (t) => {
  assert.ok(DEFAULT_MAX_SESSION_ENTRIES > 0);
  assert.ok(DEFAULT_MAX_TURN_ENTRIES > 0);
  const repo = initGitRepo(t);
  for (let i = 0; i < 6; i += 1) {
    NodeFS.writeFileSync(NodePath.join(repo, `u${i}.txt`), "hello");
  }

  const store = new SessionFileRollbackStore(repo, { maxSessionEntries: 15, maxTurnsRetained: 64 });
  for (let turn = 1; turn <= 5; turn += 1) {
    const snap = await store.captureBeforeTurn(turn);
    assert.equal(snap.mode, "git");
    assert.equal(snap.entries.size, 6);
  }

  assert.deepEqual(store.capturedTurns, [4, 5], "oldest turns evicted to stay within maxSessionEntries");
  assert.equal(store.retainedEntryCount, 12);
  assert.equal(store.blobBytes, 5, "identical 5-byte files deduplicate to one blob");

  const evictedPre = await store.preflightRollback(1);
  assert.equal(evictedPre.ok, false);
  assert.match(evictedPre.message ?? "", /no pre-turn snapshot/i);

  // Retained turn 4 still rolls back cleanly
  NodeFS.writeFileSync(NodePath.join(repo, "u0.txt"), "changed");
  const res = await store.rollbackToBeforeTurn(4);
  assert.equal(res.ok, true, res.message);
  assert.equal(NodeFS.readFileSync(NodePath.join(repo, "u0.txt"), "utf8"), "hello");
});

for (const gitMode of [true, false]) {
  test(`metadata cap: per-turn entry limit fails capture closed without treating uncaptured files as absent (git=${gitMode})`, async (t) => {
    const dir = gitMode ? initGitRepo(t) : makeTempDir(t, "eixo-rb-cap-nongit-");
    for (let i = 0; i < 10; i += 1) {
      NodeFS.writeFileSync(NodePath.join(dir, `f${i}.txt`), `data-${i}`);
    }

    const store = new SessionFileRollbackStore(dir, { maxTurnEntries: 5 });
    const snap = await store.captureBeforeTurn(1);
    assert.equal(snap.mode, "unavailable");
    assert.match(snap.unavailableReason ?? "", /limit/i);

    const pre = await store.preflightRollback(1);
    assert.equal(pre.ok, false);
    const res = await store.rollbackToBeforeTurn(1);
    assert.equal(res.ok, false);
    for (let i = 0; i < 10; i += 1) {
      assert.equal(NodeFS.readFileSync(NodePath.join(dir, `f${i}.txt`), "utf8"), `data-${i}`);
    }
  });
}

test("deferred capture: rejected capture at metadata capacity never evicts valid prior rollback history", async (t) => {
  const repo = initGitRepo(t);
  for (let i = 0; i < 4; i += 1) {
    NodeFS.writeFileSync(NodePath.join(repo, `f${i}.txt`), "v0");
  }

  const store = new SessionFileRollbackStore(repo, { maxSessionEntries: 8 });
  await store.captureBeforeTurn(1);
  await store.captureBeforeTurn(2);
  assert.deepEqual(store.capturedTurns, [1, 2]);
  assert.equal(store.retainedEntryCount, 8);

  // Prepare turn 3 with deferCommit: true and then discard it (simulating rejected turn admission).
  const prepared = await store.captureBeforeTurn(3, { deferCommit: true });
  assert.deepEqual(store.capturedTurns, [1, 2], "deferred capture must not evict prior turns before commit");
  store.discardPreparedTurn(prepared);
  assert.deepEqual(store.capturedTurns, [1, 2], "discarding deferred capture preserves prior turns");
  assert.equal((await store.preflightRollback(1)).ok, true);

  // Committing a prepared turn 3 DOES evict turn 1 to stay within maxSessionEntries.
  const prepared2 = await store.captureBeforeTurn(3, { deferCommit: true });
  store.commitCapturedTurn(prepared2);
  assert.deepEqual(store.capturedTurns, [2, 3]);
  assert.equal(store.retainedEntryCount, 8);
});

for (const gitMode of [true, false]) {
  test(`async capture: cooperatively yields to the event loop during the file capture phase (git=${gitMode})`, async (t) => {
    const dir = gitMode ? initGitRepo(t) : makeTempDir(t, "eixo-rb-async-nongit-");
    const realDir = NodeFS.realpathSync(dir);
    for (let i = 0; i < 160; i += 1) {
      NodeFS.writeFileSync(NodePath.join(dir, `f${String(i).padStart(3, "0")}.txt`), `v0-${i}`);
    }

    const store = new SessionFileRollbackStore(dir);
    let inFilePhase = false;
    let filePhaseTicks = 0;
    let running = true;

    const origLstat = NodeFS.promises.lstat;
    t.mock.method(
      NodeFS.promises,
      "lstat",
      function (this: typeof NodeFS.promises, p: NodeFS.PathLike, ...rest: Array<unknown>) {
        if (String(p).startsWith(realDir)) inFilePhase = true;
        return (origLstat as (...args: Array<unknown>) => Promise<NodeFS.Stats>).call(this, p, ...rest);
      },
    );

    const pump = () => {
      if (!running) return;
      if (inFilePhase) filePhaseTicks += 1;
      setImmediate(pump);
    };
    setImmediate(pump);

    let snap;
    try {
      snap = await store.captureBeforeTurn(1);
    } finally {
      running = false;
    }

    assert.equal(snap.mode, gitMode ? "git" : "nongit");
    assert.equal(snap.entries.size, 160);
    assert.ok(
      filePhaseTicks >= 3,
      `expected cooperative event-loop yields during file capture phase, got ${filePhaseTicks} ticks`,
    );

    // Verify captured files restore properly
    NodeFS.writeFileSync(NodePath.join(dir, "f000.txt"), "edited");
    NodeFS.writeFileSync(NodePath.join(dir, "f159.txt"), "edited");
    const res = await store.rollbackToBeforeTurn(1);
    assert.equal(res.ok, true, res.message);
    assert.equal(NodeFS.readFileSync(NodePath.join(dir, "f000.txt"), "utf8"), "v0-0");
    assert.equal(NodeFS.readFileSync(NodePath.join(dir, "f159.txt"), "utf8"), "v0-159");
  });
}

test("metadata cap: mid-turn hook and observed-file metadata are bounded and overflow blocks partial external inverse rollback", async (t) => {
  const repo = initGitRepo(t);
  NodeFS.writeFileSync(NodePath.join(repo, "in.txt"), "v0\n");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");

  const outDir = makeTempDir(t, "eixo-rb-meta-overflow-");
  const outFile = NodePath.join(outDir, "ext.txt");
  NodeFS.writeFileSync(outFile, "step0\n");

  const store = new SessionFileRollbackStore(repo, { maxTurnEntries: 4, maxSessionEntries: 6 });

  // Turn 1: record one valid outside-repo inverse edit (step0 -> step1)
  await store.captureBeforeTurn(1);
  NodeFS.writeFileSync(outFile, "step1\n");
  store.recordObservedFileChange(1, {
    id: "t1-item-1",
    threadId: "t1",
    type: "file_change",
    status: "completed",
    fileName: outFile,
    oldStr: "step0",
    newStr: "step1",
  } as any);
  assert.ok(store.retainedEntryCount <= 6);

  // Turn 2: flood observed file_change items and pre-edit hooks beyond maxTurnEntries=4
  await store.captureBeforeTurn(2);
  NodeFS.writeFileSync(outFile, "step2\n");
  for (let i = 0; i < 20; i += 1) {
    const p = NodePath.join(outDir, `extra-${i}.txt`);
    NodeFS.writeFileSync(p, `x-${i}`);
    store.stagePreEditPaths(2, [p]);
    store.recordObservedFileChange(2, {
      id: `t2-item-${i}`,
      threadId: "t1",
      type: "file_change",
      status: "completed",
      fileName: p,
      operation: "create",
    } as any);
  }
  assert.ok(
    store.retainedEntryCount <= 6,
    `retained metadata must stay within maxSessionEntries=6, got ${store.retainedEntryCount}`,
  );

  // Rolling back to before Turn 1 with includeOutsideRepo: true must NOT silently apply partial
  // external inverse history (outFile must stay preserved at "step2\n", ok: false).
  const res = await store.rollbackToBeforeTurn(1, { includeOutsideRepo: true });
  assert.equal(res.ok, false);
  assert.equal(NodeFS.readFileSync(outFile, "utf8"), "step2\n");
  assert.ok(res.skipped.some((s) => /partial external inverse/i.test(s)));
});

test("async capture: rejects a file that grows between lstat enumeration and bounded read instead of storing a torn copy", async (t) => {
  const repo = initGitRepo(t);
  const growing = NodePath.join(repo, "growing.bin");
  const realGrowing = NodePath.join(NodeFS.realpathSync(repo), "growing.bin");
  NodeFS.writeFileSync(growing, "small");

  // Deterministically grow the file past the 256 KiB small-batch bound right after lstat sees 5 bytes.
  const origLstat = NodeFS.promises.lstat;
  let grew = false;
  t.mock.method(
    NodeFS.promises,
    "lstat",
    async function (this: typeof NodeFS.promises, p: NodeFS.PathLike, ...rest: Array<unknown>) {
      const st = await (origLstat as (...args: Array<unknown>) => Promise<NodeFS.Stats>).call(this, p, ...rest);
      if (!grew && String(p) === realGrowing) {
        grew = true;
        NodeFS.writeFileSync(growing, Buffer.alloc(300 * 1024, 0x42));
      }
      return st;
    },
  );

  const store = new SessionFileRollbackStore(repo);
  const snap = await store.captureBeforeTurn(1);
  assert.equal(grew, true);
  assert.equal(snap.mode, "git");
  const entry = snap.entries.get("growing.bin");
  assert.ok(entry && entry.kind === "skipped_special", `expected skipped_special for grown file, got ${entry?.kind}`);
  assert.match(entry.detail, /size changed|grew/i);
  assert.equal(store.blobBytes, 0, "no torn partial blob may be stored");
});
