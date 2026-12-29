// Per-turn file capture and rollback for `session.rollback` (`session.rewind` with `rollbackFiles: true`).
//
// In git repositories, only dirty/staged/untracked files are snapshotted before each turn; clean
// tracked files are read back from the pre-turn HEAD commit via batched, read-only git commands.
// No mutating git commands (`git reset`, `git clean`, `git checkout`) are ever run, and directories
// are never recursively deleted. Regular files are replaced atomically via temp-file + rename so
// hardlinks and symlink ancestors are never written through. Outside-repository changes are never
// scanned broadly; only explicitly observed paths (from allowed pre-edit hooks or `file_change`
// items with unambiguous inverse edits) are tracked and restored when `includeOutsideRepo` is true.
import { execFile, spawn } from "node:child_process";
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { promisify } from "node:util";

import type { OrchestrationV2TurnItem } from "@t3tools/contracts";

import { isInside } from "./permissionPolicy.ts";

const execFileAsync = promisify(execFile);

export const DEFAULT_MAX_FILE_BYTES = 10 * 1024 * 1024; // 10 MiB per file
export const DEFAULT_MAX_TURN_BYTES = 50 * 1024 * 1024; // 50 MiB per turn
export const DEFAULT_MAX_SESSION_BYTES = 150 * 1024 * 1024; // 150 MiB total unique blobs per session
export const DEFAULT_MAX_NON_GIT_FILES = 2_000;
export const DEFAULT_MAX_TURNS_RETAINED = 64;
export const DEFAULT_MAX_TURN_ENTRIES = 20_000; // hard safety cap per capture (metadata entries)
export const DEFAULT_MAX_SESSION_ENTRIES = 50_000; // hard safety cap on retained metadata entries across turns

const GIT_TIMEOUT_MS = 10_000;
const GIT_MAX_BUFFER_BYTES = 32 * 1024 * 1024;
const GIT_LS_TREE_BATCH_SIZE = 200;
const CAPTURE_BATCH_SIZE = 32;
const CAPTURE_CONCURRENT_READ_MAX_BYTES = 256 * 1024;
const NON_GIT_WALK_YIELD_INTERVAL = 16;

const EXCLUDED_NON_GIT_DIRS = new Set([
  ".git",
  "node_modules",
  "target",
  ".venv",
  "venv",
  "__pycache__",
  ".next",
  ".nuxt",
  "dist",
  "build",
  ".cache",
  ".turbo",
]);

export interface FileRollbackLimits {
  readonly maxFileBytes?: number;
  readonly maxTurnBytes?: number;
  readonly maxSessionBytes?: number;
  readonly maxNonGitFiles?: number;
  readonly maxTurnsRetained?: number;
  readonly maxTurnEntries?: number;
  readonly maxSessionEntries?: number;
}

interface ResolvedLimits {
  readonly maxFileBytes: number;
  readonly maxTurnBytes: number;
  readonly maxSessionBytes: number;
  readonly maxNonGitFiles: number;
  readonly maxTurnsRetained: number;
  readonly maxTurnEntries: number;
  readonly maxSessionEntries: number;
}

function resolveLimits(limits?: FileRollbackLimits): ResolvedLimits {
  return {
    maxFileBytes: limits?.maxFileBytes ?? DEFAULT_MAX_FILE_BYTES,
    maxTurnBytes: limits?.maxTurnBytes ?? DEFAULT_MAX_TURN_BYTES,
    maxSessionBytes: limits?.maxSessionBytes ?? DEFAULT_MAX_SESSION_BYTES,
    maxNonGitFiles: limits?.maxNonGitFiles ?? DEFAULT_MAX_NON_GIT_FILES,
    maxTurnsRetained: Math.max(1, limits?.maxTurnsRetained ?? DEFAULT_MAX_TURNS_RETAINED),
    maxTurnEntries: Math.max(1, limits?.maxTurnEntries ?? DEFAULT_MAX_TURN_ENTRIES),
    maxSessionEntries: Math.max(1, limits?.maxSessionEntries ?? DEFAULT_MAX_SESSION_ENTRIES),
  };
}

function yieldToEventLoop(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}

function snapshotEntryCount(snap: TurnSnapshot): number {
  return (
    snap.entries.size +
    snap.outsideEdits.length +
    snap.ignoredInsideEdits.length +
    snap.stagedPreSnapshots.size +
    snap.observedItemIds.size
  );
}

interface RootIdentity {
  readonly dev: number;
  readonly ino: number;
  readonly realPath: string;
}

export interface ExternalIgnoreFingerprint {
  readonly excludePath: string | null;
  readonly excludeHash: string;
  readonly globalExcludesPath: string | null;
  readonly globalExcludesHash: string;
}

export type PostEditFingerprint =
  | { readonly kind: "absent" }
  | { readonly kind: "file"; readonly sha256: string; readonly size: number }
  | { readonly kind: "symlink"; readonly target: string }
  | { readonly kind: "unverified"; readonly reason: string };

export interface SkippedFileIdentity {
  readonly dev: number;
  readonly ino: number;
  readonly size: number;
}

export type CapturedEntry =
  | { readonly kind: "absent" }
  | { readonly kind: "file"; readonly blobHash: string; readonly mode: number; readonly size: number }
  | { readonly kind: "symlink"; readonly target: string }
  | { readonly kind: "skipped_too_large"; readonly size: number; readonly identity?: SkippedFileIdentity }
  | { readonly kind: "skipped_budget"; readonly size: number; readonly identity?: SkippedFileIdentity }
  | { readonly kind: "skipped_special"; readonly detail: string; readonly identity?: SkippedFileIdentity };

export type OutsideEditRecord =
  | {
      readonly kind: "pre_snapshot";
      readonly absPath: string;
      readonly canonicalParent: string;
      readonly entry: CapturedEntry;
      expectedPost?: PostEditFingerprint;
    }
  | {
      readonly kind: "inverse_created";
      readonly absPath: string;
      readonly canonicalParent: string;
      readonly expectedPost: PostEditFingerprint;
    }
  | { readonly kind: "inverse_replace"; readonly absPath: string; readonly canonicalParent: string; readonly oldStr: string; readonly newStr: string }
  | { readonly kind: "inverse_diff"; readonly absPath: string; readonly canonicalParent: string; readonly diffStr: string }
  | { readonly kind: "unrecoverable"; readonly absPath: string; readonly reason: string };

interface StagedPreSnapshot {
  readonly absPath: string;
  readonly canonicalParent: string;
  readonly inside: boolean;
  readonly entry: CapturedEntry;
}

export interface TurnSnapshot {
  readonly uiTurn: number;
  readonly capturedAtMs: number;
  readonly mode: "git" | "nongit" | "unavailable";
  readonly rootDir: string;
  readonly rootIdentity: RootIdentity | null;
  readonly headCommit: string | null;
  readonly externalIgnoreFingerprint: ExternalIgnoreFingerprint | null;
  readonly entries: Map<string, CapturedEntry>;
  readonly unavailableReason?: string;
  readonly captureWarnings: Array<string>;
  turnBytesUsed: number;
  readonly outsideEdits: Array<OutsideEditRecord>;
  readonly ignoredInsideEdits: Array<OutsideEditRecord>;
  readonly stagedPreSnapshots: Map<string, StagedPreSnapshot>;
  readonly preCapturedPaths: Set<string>;
  readonly observedItemIds: Set<string>;
  outsideMetadataOverflow: boolean;
}

export interface FileRollbackPreflight {
  readonly ok: boolean;
  readonly message?: string;
}

export interface FileRollbackResult {
  readonly ok: boolean;
  readonly restored: number;
  readonly removed: number;
  readonly recreated: number;
  readonly outsideRestored: number;
  readonly outsideRemoved: number;
  readonly skipped: ReadonlyArray<string>;
  readonly errors: ReadonlyArray<string>;
  readonly headMoved: boolean;
  readonly message: string;
}

class BlobStore {
  readonly #blobs = new Map<string, Buffer>();
  #totalBytes = 0;
  readonly #maxBytes: number;

  constructor(maxBytes: number) {
    this.#maxBytes = maxBytes;
  }

  put(content: Buffer): string | null {
    const hash = NodeCrypto.createHash("sha256").update(content).digest("hex");
    if (this.#blobs.has(hash)) return hash;
    if (this.#totalBytes + content.length > this.#maxBytes) return null;
    this.#blobs.set(hash, content);
    this.#totalBytes += content.length;
    return hash;
  }

  get(hash: string): Buffer | undefined {
    return this.#blobs.get(hash);
  }

  retainOnly(referenced: ReadonlySet<string>): void {
    for (const [hash, buf] of this.#blobs) {
      if (!referenced.has(hash)) {
        this.#blobs.delete(hash);
        this.#totalBytes -= buf.length;
      }
    }
  }

  clear(): void {
    this.#blobs.clear();
    this.#totalBytes = 0;
  }

  get totalBytes(): number {
    return this.#totalBytes;
  }
}

type GitResult<T> =
  | { readonly ok: true; readonly stdout: T }
  | { readonly ok: false; readonly exitCode: number | null; readonly code: string | null; readonly stderr: string };

async function runGitText(cwd: string, args: ReadonlyArray<string>): Promise<GitResult<string>> {
  try {
    const { stdout } = await execFileAsync("git", [...args], {
      cwd,
      encoding: "utf8",
      maxBuffer: GIT_MAX_BUFFER_BYTES,
      timeout: GIT_TIMEOUT_MS,
    });
    return { ok: true, stdout };
  } catch (err) {
    const e = err as NodeJS.ErrnoException & { code?: string | number; stderr?: string | Buffer };
    const exitCode = typeof e.code === "number" ? e.code : null;
    const code = typeof e.code === "string" ? e.code : null;
    const stderr = typeof e.stderr === "string" ? e.stderr : Buffer.isBuffer(e.stderr) ? e.stderr.toString("utf8") : (e.message ?? "");
    return { ok: false, exitCode, code, stderr: stderr.trim() };
  }
}

async function runGitWithStdin(
  cwd: string,
  args: ReadonlyArray<string>,
  stdinData: Buffer | string,
  allowExitCodes: ReadonlySet<number> = new Set([0]),
): Promise<{ readonly ok: true; readonly stdout: Buffer; readonly exitCode: number } | { readonly ok: false; readonly detail: string }> {
  return new Promise((resolve) => {
    const child = spawn("git", [...args], { cwd, stdio: ["pipe", "pipe", "pipe"] });
    const stdoutChunks: Array<Buffer> = [];
    const stderrChunks: Array<Buffer> = [];
    let totalStdout = 0;
    let settled = false;
    const finish = (res: { readonly ok: true; readonly stdout: Buffer; readonly exitCode: number } | { readonly ok: false; readonly detail: string }) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(res);
    };
    const timer = setTimeout(() => {
      try {
        child.kill("SIGKILL");
      } catch {}
      finish({ ok: false, detail: `git ${args[0] ?? ""} timed out` });
    }, GIT_TIMEOUT_MS);

    child.stdout.on("data", (chunk: Buffer) => {
      totalStdout += chunk.length;
      if (totalStdout > GIT_MAX_BUFFER_BYTES) {
        try {
          child.kill("SIGKILL");
        } catch {}
        finish({ ok: false, detail: `git ${args[0] ?? ""} output exceeded buffer limit` });
        return;
      }
      stdoutChunks.push(chunk);
    });
    child.stderr.on("data", (chunk: Buffer) => stderrChunks.push(chunk));
    child.on("error", (err) => finish({ ok: false, detail: err.message }));
    child.on("close", (code) => {
      const exitCode = code ?? -1;
      if (allowExitCodes.has(exitCode)) {
        finish({ ok: true, stdout: Buffer.concat(stdoutChunks), exitCode });
      } else {
        const errText = Buffer.concat(stderrChunks).toString("utf8").trim();
        finish({ ok: false, detail: errText || `git exited with code ${exitCode}` });
      }
    });
    child.stdin.on("error", () => {});
    child.stdin.end(stdinData);
  });
}

type DetectGitResult =
  | { readonly kind: "git"; readonly rootDir: string }
  | { readonly kind: "nongit" }
  | { readonly kind: "error"; readonly detail: string };

function findNearestDotGit(startDir: string): string | null {
  let cur = NodePath.resolve(startDir);
  while (true) {
    const candidate = NodePath.join(cur, ".git");
    try {
      NodeFS.lstatSync(candidate);
      return candidate;
    } catch {}
    const parent = NodePath.dirname(cur);
    if (parent === cur) return null;
    cur = parent;
  }
}

async function detectGitRoot(cwd: string): Promise<DetectGitResult> {
  const res = await runGitText(cwd, ["rev-parse", "--show-toplevel"]);
  if (res.ok) {
    const trimmed = res.stdout.trim();
    if (!trimmed) return { kind: "error", detail: "git rev-parse returned empty repository root." };
    try {
      return { kind: "git", rootDir: NodeFS.realpathSync(trimmed) };
    } catch {
      return { kind: "error", detail: `Repository root could not be resolved: ${trimmed}` };
    }
  }
  if (res.code === "ENOENT") {
    // git binary not installed; fall back to bounded non-git capture.
    return { kind: "nongit" };
  }
  if (res.exitCode === 128 && /not a git repository/iu.test(res.stderr)) {
    const dotGit = findNearestDotGit(cwd);
    if (dotGit !== null) {
      return {
        kind: "error",
        detail: `Found ${dotGit} but git could not read the repository (possibly corrupt HEAD or permissions).`,
      };
    }
    return { kind: "nongit" };
  }
  return { kind: "error", detail: `Could not inspect git repository: ${res.stderr || `exit ${res.exitCode}`}` };
}

type GitHeadResult =
  | { readonly kind: "commit"; readonly sha: string }
  | { readonly kind: "unborn" }
  | { readonly kind: "error"; readonly detail: string };

async function getGitHead(repoRoot: string): Promise<GitHeadResult> {
  const res = await runGitText(repoRoot, ["rev-parse", "--verify", "--quiet", "HEAD"]);
  if (res.ok) {
    const sha = res.stdout.trim();
    if (/^[0-9a-f]{40,}$/iu.test(sha)) return { kind: "commit", sha };
    return { kind: "error", detail: `Unexpected git HEAD output: ${sha}` };
  }
  // Confirm genuinely unborn branch (symbolic HEAD exists, no commits yet) rather than corrupt repo.
  const sym = await runGitText(repoRoot, ["symbolic-ref", "-q", "HEAD"]);
  if (sym.ok && sym.stdout.trim().startsWith("refs/")) {
    return { kind: "unborn" };
  }
  return { kind: "error", detail: `Could not read git HEAD: ${res.stderr || `exit ${res.exitCode}`}` };
}

/** Parses `git status --porcelain=v1 -z --untracked-files=all` into repo-relative POSIX paths. */
export function parseGitStatusPorcelainZ(stdout: string): Set<string> {
  const paths = new Set<string>();
  const tokens = stdout.split("\0");
  for (let i = 0; i < tokens.length; i += 1) {
    const entry = tokens[i];
    if (!entry || entry.length < 4) continue;
    const xy = entry.slice(0, 2);
    const path1 = entry.slice(3);
    if (path1) paths.add(path1);
    if (xy[0] === "R" || xy[0] === "C" || xy[1] === "R" || xy[1] === "C") {
      const path2 = tokens[i + 1];
      i += 1;
      if (path2) paths.add(path2);
    }
  }
  return paths;
}

async function listGitStatusPaths(
  repoRoot: string,
): Promise<{ readonly ok: true; readonly paths: Set<string> } | { readonly ok: false; readonly detail: string }> {
  const res = await runGitText(repoRoot, ["status", "--porcelain=v1", "-z", "--untracked-files=all"]);
  if (!res.ok) return { ok: false, detail: `git status failed: ${res.stderr || `exit ${res.exitCode}`}` };
  return { ok: true, paths: parseGitStatusPorcelainZ(res.stdout) };
}

async function listGitDiffFromCommit(
  repoRoot: string,
  commit: string,
): Promise<{ readonly ok: true; readonly paths: Set<string> } | { readonly ok: false; readonly detail: string }> {
  const res = await runGitText(repoRoot, ["--literal-pathspecs", "diff", "--name-only", "--no-renames", "-z", commit]);
  if (!res.ok) return { ok: false, detail: `git diff failed: ${res.stderr || `exit ${res.exitCode}`}` };
  const paths = new Set<string>();
  for (const token of res.stdout.split("\0")) {
    if (token) paths.add(token);
  }
  return { ok: true, paths };
}

async function listGitTrackedFiles(
  repoRoot: string,
): Promise<{ readonly ok: true; readonly paths: Set<string> } | { readonly ok: false; readonly detail: string }> {
  const res = await runGitText(repoRoot, ["ls-files", "-z"]);
  if (!res.ok) return { ok: false, detail: `git ls-files failed: ${res.stderr || `exit ${res.exitCode}`}` };
  const paths = new Set<string>();
  for (const token of res.stdout.split("\0")) {
    if (token) paths.add(token);
  }
  return { ok: true, paths };
}

interface GitTreeEntry {
  readonly mode: string;
  readonly type: string;
  readonly oid: string;
}

async function batchGetGitTreeEntries(
  repoRoot: string,
  commit: string,
  relPaths: ReadonlyArray<string>,
): Promise<{ readonly ok: true; readonly entries: Map<string, GitTreeEntry> } | { readonly ok: false; readonly detail: string }> {
  const entries = new Map<string, GitTreeEntry>();
  for (let i = 0; i < relPaths.length; i += GIT_LS_TREE_BATCH_SIZE) {
    const chunk = relPaths.slice(i, i + GIT_LS_TREE_BATCH_SIZE);
    const res = await runGitText(repoRoot, ["--literal-pathspecs", "ls-tree", "-z", commit, "--", ...chunk]);
    if (!res.ok) {
      return { ok: false, detail: `git ls-tree failed: ${res.stderr || `exit ${res.exitCode}`}` };
    }
    for (const token of res.stdout.split("\0")) {
      if (!token) continue;
      const tab = token.indexOf("\t");
      if (tab === -1) continue;
      const meta = token.slice(0, tab).split(" ");
      const rel = token.slice(tab + 1);
      if (meta.length >= 3 && rel) {
        entries.set(rel, { mode: meta[0]!, type: meta[1]!, oid: meta[2]! });
      }
    }
  }
  return { ok: true, entries };
}

async function batchReadGitBlobs(
  repoRoot: string,
  oids: ReadonlyArray<string>,
): Promise<{ readonly ok: true; readonly blobs: Map<string, Buffer> } | { readonly ok: false; readonly detail: string }> {
  const unique = [...new Set(oids)];
  const blobs = new Map<string, Buffer>();
  if (unique.length === 0) return { ok: true, blobs };
  const res = await runGitWithStdin(repoRoot, ["cat-file", "--batch"], `${unique.join("\n")}\n`);
  if (!res.ok) return { ok: false, detail: `git cat-file --batch failed: ${res.detail}` };

  const buf = res.stdout;
  let offset = 0;
  for (const expectedOid of unique) {
    const nl = buf.indexOf(0x0a, offset);
    if (nl === -1) return { ok: false, detail: `Truncated git cat-file header for ${expectedOid}` };
    const header = buf.subarray(offset, nl).toString("utf8");
    offset = nl + 1;
    const parts = header.split(" ");
    if (parts.length < 3 || parts[1] !== "blob") {
      return { ok: false, detail: `Unexpected git object header for ${expectedOid}: ${header}` };
    }
    const size = Number.parseInt(parts[2]!, 10);
    if (!Number.isFinite(size) || size < 0 || offset + size > buf.length) {
      return { ok: false, detail: `Invalid blob size in git cat-file for ${expectedOid}` };
    }
    blobs.set(expectedOid, Buffer.from(buf.subarray(offset, offset + size)));
    offset += size;
    if (buf[offset] === 0x0a) offset += 1;
  }
  return { ok: true, blobs };
}

async function batchCheckIgnored(
  repoRoot: string,
  relPaths: ReadonlyArray<string>,
): Promise<{ readonly ok: true; readonly ignored: Set<string> } | { readonly ok: false; readonly detail: string }> {
  const ignored = new Set<string>();
  if (relPaths.length === 0) return { ok: true, ignored };
  // `--no-index` ensures preexisting ignored files that were later force-added (`git add -f`)
  // or committed are still recognized as ignored under the restored ignore rules.
  // git check-ignore exits 0 if at least one path is ignored, 1 if none are ignored, 128 on error.
  const stdin = `${relPaths.join("\0")}\0`;
  const res = await runGitWithStdin(repoRoot, ["check-ignore", "--no-index", "--stdin", "-z"], stdin, new Set([0, 1]));
  if (!res.ok) return { ok: false, detail: `git check-ignore failed: ${res.detail}` };
  for (const token of res.stdout.toString("utf8").split("\0")) {
    if (token) ignored.add(token);
  }
  return { ok: true, ignored };
}

function isIgnoreRulePath(relPath: string): boolean {
  const base = relPath.split("/").at(-1)?.toLowerCase() ?? "";
  return base === ".gitignore" || relPath === ".git/info/exclude";
}

const MAX_IGNORE_RULE_FILE_BYTES = 2 * 1024 * 1024;

function hashIgnoreRuleFile(absPath: string): string {
  let stat: NodeFS.Stats;
  try {
    stat = NodeFS.statSync(absPath);
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    if (code === "ENOENT" || code === "ENOTDIR") return "absent";
    return `error:${code ?? "stat-failed"}`;
  }
  if (!stat.isFile()) return "error:not-a-file";
  if (stat.size > MAX_IGNORE_RULE_FILE_BYTES) return "error:too-large";
  try {
    const content = NodeFS.readFileSync(absPath);
    return NodeCrypto.createHash("sha256").update(content).digest("hex");
  } catch (err) {
    return `error:${(err as NodeJS.ErrnoException).code ?? "read-failed"}`;
  }
}

async function fingerprintExternalIgnoreRules(repoRoot: string): Promise<ExternalIgnoreFingerprint> {
  const [excludeRes, globalRes] = await Promise.all([
    runGitText(repoRoot, ["rev-parse", "--git-path", "info/exclude"]),
    runGitText(repoRoot, ["config", "--path", "--get", "core.excludesfile"]),
  ]);

  let excludePath: string | null = null;
  let excludeHash: string;
  if (excludeRes.ok && excludeRes.stdout.trim().length > 0) {
    excludePath = NodePath.resolve(repoRoot, excludeRes.stdout.trim());
    excludeHash = hashIgnoreRuleFile(excludePath);
  } else {
    excludeHash = "error:git-path-failed";
  }

  let globalExcludesPath: string | null = null;
  let globalExcludesHash: string;
  if (globalRes.ok && globalRes.stdout.trim().length > 0) {
    globalExcludesPath = NodePath.resolve(repoRoot, globalRes.stdout.trim());
    globalExcludesHash = hashIgnoreRuleFile(globalExcludesPath);
  } else if (!globalRes.ok && globalRes.exitCode === 1) {
    const xdg = process.env.XDG_CONFIG_HOME?.trim();
    const defaultGlobal = xdg
      ? NodePath.join(xdg, "git", "ignore")
      : NodePath.join(NodeOS.homedir(), ".config", "git", "ignore");
    globalExcludesPath = NodePath.resolve(defaultGlobal);
    globalExcludesHash = hashIgnoreRuleFile(globalExcludesPath);
  } else {
    globalExcludesHash = "error:git-config-failed";
  }

  return { excludePath, excludeHash, globalExcludesPath, globalExcludesHash };
}

function externalIgnoreRulesChanged(
  before: ExternalIgnoreFingerprint | null,
  after: ExternalIgnoreFingerprint | null,
): boolean {
  if (!before || !after) return true;
  if (before.excludeHash.startsWith("error:") || after.excludeHash.startsWith("error:")) return true;
  if (before.globalExcludesHash.startsWith("error:") || after.globalExcludesHash.startsWith("error:")) return true;
  if (before.excludePath !== after.excludePath || before.excludeHash !== after.excludeHash) return true;
  if (before.globalExcludesPath !== after.globalExcludesPath || before.globalExcludesHash !== after.globalExcludesHash) {
    return true;
  }
  return false;
}

function capturePostEditFingerprint(absPath: string, maxFileBytes: number): PostEditFingerprint {
  let stat: NodeFS.Stats;
  try {
    stat = NodeFS.lstatSync(absPath);
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    if (code === "ENOENT" || code === "ENOTDIR") return { kind: "absent" };
    return { kind: "unverified", reason: `could not inspect post-edit state (${code ?? "stat failed"})` };
  }
  if (stat.isSymbolicLink()) {
    try {
      return { kind: "symlink", target: NodeFS.readlinkSync(absPath) };
    } catch {
      return { kind: "unverified", reason: "could not read post-edit symlink target" };
    }
  }
  if (stat.isDirectory()) {
    return { kind: "unverified", reason: "post-edit path is a directory" };
  }
  if (!stat.isFile()) {
    return { kind: "unverified", reason: "post-edit path is not a regular file" };
  }
  if (stat.size > maxFileBytes) {
    return { kind: "unverified", reason: "post-edit file exceeds size limit for verification" };
  }
  try {
    const content = NodeFS.readFileSync(absPath);
    if (content.length > maxFileBytes) {
      return { kind: "unverified", reason: "post-edit file exceeds size limit for verification" };
    }
    const sha256 = NodeCrypto.createHash("sha256").update(content).digest("hex");
    return { kind: "file", sha256, size: content.length };
  } catch (err) {
    return {
      kind: "unverified",
      reason: `could not read post-edit state (${(err as NodeJS.ErrnoException).code ?? "read failed"})`,
    };
  }
}

function formatPathPreview(paths: ReadonlyArray<string>): string {
  const preview = paths.slice(0, 2).join(", ");
  const more = paths.length > 2 ? ` (+${paths.length - 2} more)` : "";
  return `${preview}${more}`;
}

function formatSkippedSourceMissingRefusal(missingPaths: ReadonlyArray<string>): string {
  return (
    `File rollback refused: pre-turn snapshot skipped ${plural(missingPaths.length, "file")} ` +
    `(${formatPathPreview(missingPaths)}) that ${missingPaths.length === 1 ? "is" : "are"} now missing or replaced, ` +
    `so restoring or deleting workspace files could destroy the only remaining copy.`
  );
}

function formatExternalIgnoreRefusal(implicitDeletions: ReadonlyArray<string>): string {
  return (
    `File rollback refused: Git ignore/exclude rules changed since the pre-turn snapshot, ` +
    `so deleting ${plural(implicitDeletions.length, "untracked file")} ` +
    `(${formatPathPreview(implicitDeletions)}) is unsafe (previously ignored files could be lost).`
  );
}

function getRootIdentity(rootDir: string): RootIdentity | null {
  try {
    const realPath = NodeFS.realpathSync(rootDir);
    const stat = NodeFS.statSync(realPath);
    if (!stat.isDirectory()) return null;
    return { dev: stat.dev, ino: stat.ino, realPath };
  } catch {
    return null;
  }
}

function verifyRootIdentity(rootDir: string, expected: RootIdentity | null): string | null {
  if (!expected) return "Workspace root identity was not recorded.";
  const current = getRootIdentity(rootDir);
  if (!current) return `Workspace directory no longer exists or is not accessible (${rootDir}).`;
  if (current.dev !== expected.dev || current.ino !== expected.ino || current.realPath !== expected.realPath) {
    return `Workspace directory identity changed since snapshot (${rootDir}); refusing rollback.`;
  }
  return null;
}

function hasGitSegment(absOrRelPath: string): boolean {
  return absOrRelPath.split(/[/\\]+/u).some((part) => part.toLowerCase() === ".git");
}

function isSafeRepoRelativePath(relPath: string): boolean {
  if (!relPath || relPath.includes("\0") || NodePath.isAbsolute(relPath)) return false;
  const parts = relPath.split("/");
  if (parts.some((p) => p === "" || p === "." || p === ".." || p.toLowerCase() === ".git")) return false;
  return true;
}

function toPosixRelative(rootDir: string, absPath: string): string {
  return NodePath.relative(rootDir, absPath).split(NodePath.sep).join("/");
}

/**
 * Verifies no intermediate directory component strictly below `baseDir` is a symlink or non-directory.
 * Components that do not exist yet are allowed (e.g. when recreating a file in a deleted subfolder).
 */
function verifyNoSymlinkAncestorsBelow(absPath: string, baseDir: string): string | null {
  const rel = NodePath.relative(baseDir, absPath);
  if (!rel || rel.startsWith("..") || NodePath.isAbsolute(rel)) {
    return `Path escapes workspace root: ${absPath}`;
  }
  const parts = rel.split(NodePath.sep);
  let cur = baseDir;
  // Check every ancestor directory (all parts except the leaf).
  for (let i = 0; i < parts.length - 1; i += 1) {
    const part = parts[i]!;
    if (part.toLowerCase() === ".git") return `Refusing path inside .git: ${absPath}`;
    cur = NodePath.join(cur, part);
    try {
      const st = NodeFS.lstatSync(cur);
      if (st.isSymbolicLink()) return `Refusing to traverse symlink ancestor: ${cur}`;
      if (!st.isDirectory()) return `Conflicting non-directory ancestor: ${cur}`;
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return null;
      return `Cannot inspect ancestor ${cur}: ${(err as NodeJS.ErrnoException).code ?? "error"}`;
    }
  }
  return null;
}

async function verifyNoSymlinkAncestorsBelowAsync(
  absPath: string,
  baseDir: string,
  verifiedDirs: Set<string>,
): Promise<string | null> {
  const rel = NodePath.relative(baseDir, absPath);
  if (!rel || rel.startsWith("..") || NodePath.isAbsolute(rel)) {
    return `Path escapes workspace root: ${absPath}`;
  }
  const parts = rel.split(NodePath.sep);
  let cur = baseDir;
  for (let i = 0; i < parts.length - 1; i += 1) {
    const part = parts[i]!;
    if (part.toLowerCase() === ".git") return `Refusing path inside .git: ${absPath}`;
    cur = NodePath.join(cur, part);
    if (verifiedDirs.has(cur)) continue;
    try {
      const st = await NodeFS.promises.lstat(cur);
      if (st.isSymbolicLink()) return `Refusing to traverse symlink ancestor: ${cur}`;
      if (!st.isDirectory()) return `Conflicting non-directory ancestor: ${cur}`;
      verifiedDirs.add(cur);
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return null;
      return `Cannot inspect ancestor ${cur}: ${(err as NodeJS.ErrnoException).code ?? "error"}`;
    }
  }
  return null;
}

/**
 * Resolves the canonical parent directory for an outside-repo path without following symlinks in
 * newly-created trailing segments. Returns null if the path contains `.git` or has a symlink ancestor
 * below the nearest existing directory.
 */
function resolveCanonicalParent(absPath: string): string | null {
  if (hasGitSegment(absPath)) return null;
  const parent = NodePath.dirname(absPath);
  // Walk up until we find an existing ancestor, recording missing segments.
  const missing: Array<string> = [];
  let cur = parent;
  while (true) {
    try {
      const st = NodeFS.lstatSync(cur);
      if (st.isSymbolicLink()) {
        // An existing symlink directory on an outside path is resolved to its real target at capture time,
        // and we reject if a symlink was swapped later.
        const real = NodeFS.realpathSync(cur);
        if (hasGitSegment(real)) return null;
        return missing.length === 0 ? real : NodePath.join(real, ...missing.reverse());
      }
      if (!st.isDirectory()) return null;
      const real = NodeFS.realpathSync(cur);
      if (hasGitSegment(real)) return null;
      return missing.length === 0 ? real : NodePath.join(real, ...missing.reverse());
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "ENOENT") return null;
      const next = NodePath.dirname(cur);
      if (next === cur) return null;
      missing.push(NodePath.basename(cur));
      cur = next;
    }
  }
}

function verifyOutsideParentForMutation(absPath: string, expectedCanonicalParent: string): string | null {
  if (hasGitSegment(absPath)) return `Refusing path inside .git: ${absPath}`;
  const parent = NodePath.dirname(absPath);
  // Ensure parent itself (if existing) is not a symlink pointing elsewhere and matches expectedCanonicalParent.
  try {
    const st = NodeFS.lstatSync(parent);
    if (st.isSymbolicLink()) return `Refusing to write through symlink parent directory: ${parent}`;
    if (!st.isDirectory()) return `Conflicting non-directory parent: ${parent}`;
    const real = NodeFS.realpathSync(parent);
    if (real !== expectedCanonicalParent) {
      return `Parent directory identity changed (${parent}); refusing outside-repo write`;
    }
    return null;
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "ENOENT") {
      return `Cannot inspect parent ${parent}: ${(err as NodeJS.ErrnoException).code ?? "error"}`;
    }
    const resolved = resolveCanonicalParent(absPath);
    if (resolved !== expectedCanonicalParent) {
      return `Parent directory path changed (${parent}); refusing outside-repo write`;
    }
    return null;
  }
}

function isUnsafeNonGitRoot(dir: string): string | null {
  let resolved: string;
  try {
    resolved = NodeFS.realpathSync(dir);
  } catch {
    resolved = NodePath.resolve(dir);
  }
  if (NodePath.dirname(resolved) === resolved) {
    return "Workspace is the filesystem root; full directory capture is disabled for safety.";
  }
  let home: string;
  try {
    home = NodeFS.realpathSync(NodeOS.homedir());
  } catch {
    home = NodePath.resolve(NodeOS.homedir());
  }
  if (resolved === home || home.startsWith(resolved.endsWith(NodePath.sep) ? resolved : resolved + NodePath.sep)) {
    return "Workspace is the home directory (or an ancestor of it); full directory capture is disabled for safety.";
  }
  return null;
}

const OPEN_NOFOLLOW_FLAGS =
  NodeFS.constants.O_RDONLY | (NodeFS.constants.O_NOFOLLOW ?? 0) | (NodeFS.constants.O_NONBLOCK ?? 0);

type StatClassification =
  | { readonly kind: "regular"; readonly identity: SkippedFileIdentity }
  | { readonly kind: "symlink"; readonly identity: SkippedFileIdentity }
  | { readonly kind: "entry"; readonly entry: CapturedEntry; readonly warningDetail?: string };

function classifyStatForCapture(stat: NodeFS.Stats, limits: ResolvedLimits): StatClassification {
  const identity: SkippedFileIdentity = { dev: stat.dev, ino: stat.ino, size: stat.size };
  if (stat.isSymbolicLink()) return { kind: "symlink", identity };
  if (stat.isDirectory()) return { kind: "entry", entry: { kind: "skipped_special", detail: "directory", identity } };
  if (!stat.isFile()) return { kind: "entry", entry: { kind: "skipped_special", detail: "non-regular file", identity } };
  if (stat.size > limits.maxFileBytes) {
    return {
      kind: "entry",
      entry: { kind: "skipped_too_large", size: stat.size, identity },
      warningDetail: "exceeds size limit",
    };
  }
  return { kind: "regular", identity };
}

function capturePathEntry(
  absPath: string,
  blobs: BlobStore,
  limits: ResolvedLimits,
  budget: { turnBytesUsed: number },
): CapturedEntry {
  let stat: NodeFS.Stats;
  try {
    stat = NodeFS.lstatSync(absPath);
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    if (code === "ENOENT" || code === "ENOTDIR") return { kind: "absent" };
    return { kind: "skipped_special", detail: code ?? "stat failed" };
  }
  const classified = classifyStatForCapture(stat, limits);
  if (classified.kind === "entry") return classified.entry;
  if (classified.kind === "symlink") {
    try {
      return { kind: "symlink", target: NodeFS.readlinkSync(absPath) };
    } catch {
      return { kind: "skipped_special", detail: "unreadable symlink", identity: classified.identity };
    }
  }
  if (budget.turnBytesUsed + stat.size > limits.maxTurnBytes) {
    return { kind: "skipped_budget", size: stat.size, identity: classified.identity };
  }
  let content: Buffer;
  try {
    content = NodeFS.readFileSync(absPath);
  } catch (err) {
    return { kind: "skipped_special", detail: (err as NodeJS.ErrnoException).code ?? "read failed", identity: classified.identity };
  }
  const actualIdentity: SkippedFileIdentity = { dev: stat.dev, ino: stat.ino, size: content.length };
  if (content.length > limits.maxFileBytes) {
    return { kind: "skipped_too_large", size: content.length, identity: actualIdentity };
  }
  const hash = blobs.put(content);
  if (hash === null) {
    return { kind: "skipped_budget", size: content.length, identity: actualIdentity };
  }
  budget.turnBytesUsed += content.length;
  return { kind: "file", blobHash: hash, mode: stat.mode & 0o777, size: content.length };
}

type BoundedReadResult =
  | { readonly kind: "ok"; readonly content: Buffer; readonly identity: SkippedFileIdentity }
  | { readonly kind: "too_large"; readonly size: number; readonly identity: SkippedFileIdentity }
  | { readonly kind: "special"; readonly detail: string; readonly identity: SkippedFileIdentity };

/**
 * Opens a regular file without following symlinks (`O_NOFOLLOW | O_NONBLOCK`), verifies `fstat`
 * matches the expected `(dev, ino, size)` regular file, and reads into a single `size + 1` byte
 * buffer bounded by `maxBytes` so concurrent growth or truncation is rejected rather than storing
 * a torn partial file or exceeding batch memory bounds.
 */
async function readRegularFileNoFollowBounded(
  absPath: string,
  expectedStat: NodeFS.Stats,
  maxBytes: number,
  maxFileBytes: number,
): Promise<BoundedReadResult> {
  const baseIdentity: SkippedFileIdentity = { dev: expectedStat.dev, ino: expectedStat.ino, size: expectedStat.size };
  let fh: NodeFS.promises.FileHandle | null = null;
  try {
    fh = await NodeFS.promises.open(absPath, OPEN_NOFOLLOW_FLAGS);
    const fstat = await fh.stat();
    const fIdentity: SkippedFileIdentity = { dev: fstat.dev, ino: fstat.ino, size: fstat.size };
    if (!fstat.isFile()) {
      return { kind: "special", detail: "non-regular file", identity: fIdentity };
    }
    if (fstat.dev !== expectedStat.dev || fstat.ino !== expectedStat.ino) {
      return { kind: "special", detail: "file identity changed during capture", identity: fIdentity };
    }
    if (fstat.size > maxFileBytes) {
      return { kind: "too_large", size: fstat.size, identity: fIdentity };
    }
    if (fstat.size !== expectedStat.size || fstat.size > maxBytes) {
      return { kind: "special", detail: "file size changed during capture", identity: fIdentity };
    }

    const expectedSize = fstat.size;
    // Allocate a single buffer of expectedSize + 1 so we detect concurrent growth without extra copies.
    const buf = Buffer.allocUnsafe(expectedSize + 1);
    let total = 0;
    while (total < buf.length) {
      const { bytesRead } = await fh.read(buf, total, buf.length - total, null);
      if (bytesRead === 0) break;
      total += bytesRead;
    }
    if (total > expectedSize) {
      if (total > maxFileBytes) {
        return { kind: "too_large", size: total, identity: { dev: fstat.dev, ino: fstat.ino, size: total } };
      }
      return { kind: "special", detail: "file grew during capture", identity: { dev: fstat.dev, ino: fstat.ino, size: total } };
    }
    if (total < expectedSize) {
      return { kind: "special", detail: "file shrank during capture", identity: { dev: fstat.dev, ino: fstat.ino, size: total } };
    }
    const content = expectedSize === 0 ? Buffer.alloc(0) : buf.subarray(0, expectedSize);
    return { kind: "ok", content, identity: { dev: fstat.dev, ino: fstat.ino, size: expectedSize } };
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code ?? "read failed";
    return {
      kind: "special",
      detail: code === "ELOOP" ? "symlink substituted during capture" : code,
      identity: baseIdentity,
    };
  } finally {
    if (fh) await fh.close().catch(() => {});
  }
}

async function walkNonGitFilesAsync(
  rootDir: string,
  maxFiles: number,
): Promise<{ readonly ok: true; readonly files: Array<string> } | { readonly ok: false; readonly reason: string }> {
  const files: Array<string> = [];
  const stack: Array<string> = [rootDir];
  let dirsVisited = 0;
  while (stack.length > 0) {
    const dir = stack.pop()!;
    let dirents: Array<NodeFS.Dirent>;
    try {
      dirents = await NodeFS.promises.readdir(dir, { withFileTypes: true });
    } catch (err) {
      const code = (err as NodeJS.ErrnoException).code ?? "error";
      return { ok: false, reason: `Could not read workspace directory ${dir} (${code}).` };
    }
    for (const d of dirents) {
      if (d.isDirectory() && EXCLUDED_NON_GIT_DIRS.has(d.name)) continue;
      if (d.name.toLowerCase() === ".git") continue;
      const full = NodePath.join(dir, d.name);
      if (d.isDirectory()) {
        stack.push(full);
      } else {
        files.push(full);
        if (files.length > maxFiles) {
          return {
            ok: false,
            reason: `Non-git workspace exceeds safe snapshot limit (${maxFiles} files).`,
          };
        }
      }
    }
    dirsVisited += 1;
    if (dirsVisited % NON_GIT_WALK_YIELD_INTERVAL === 0 && stack.length > 0) {
      await yieldToEventLoop();
    }
  }
  return { ok: true, files };
}

type AsyncCapturePrep =
  | { readonly kind: "done"; readonly entry: CapturedEntry; readonly warning?: string }
  | { readonly kind: "read_small"; readonly absPath: string; readonly stat: NodeFS.Stats }
  | { readonly kind: "read_large"; readonly absPath: string; readonly stat: NodeFS.Stats };

/**
 * Captures a list of workspace files in bounded async batches with cooperative event-loop yields
 * so large captures do not stall unrelated sessions sharing the daemon.
 */
async function capturePathsBatched(input: {
  readonly rootDir: string;
  readonly items: ReadonlyArray<{ readonly relPath: string; readonly absPath: string }>;
  readonly blobs: BlobStore;
  readonly limits: ResolvedLimits;
  readonly budget: { turnBytesUsed: number };
  readonly entries: Map<string, CapturedEntry>;
  readonly captureWarnings: Array<string>;
  readonly stopOnBudgetExceeded: boolean;
}): Promise<{ readonly budgetExceeded: boolean }> {
  const { rootDir, items, blobs, limits, budget, entries, captureWarnings, stopOnBudgetExceeded } = input;
  const verifiedDirs = new Set<string>();

  for (let start = 0; start < items.length; start += CAPTURE_BATCH_SIZE) {
    const batch = items.slice(start, start + CAPTURE_BATCH_SIZE);

    // Step 1: verify ancestors and lstat each path in this bounded batch.
    const preps: Array<AsyncCapturePrep> = await Promise.all(
      batch.map(async ({ relPath, absPath }): Promise<AsyncCapturePrep> => {
        const ancestorErr = await verifyNoSymlinkAncestorsBelowAsync(absPath, rootDir, verifiedDirs);
        if (ancestorErr) {
          return {
            kind: "done",
            entry: { kind: "skipped_special", detail: ancestorErr },
            warning: `${relPath} (${ancestorErr})`,
          };
        }
        let stat: NodeFS.Stats;
        try {
          stat = await NodeFS.promises.lstat(absPath);
        } catch (err) {
          const code = (err as NodeJS.ErrnoException).code;
          if (code === "ENOENT" || code === "ENOTDIR") return { kind: "done", entry: { kind: "absent" } };
          return { kind: "done", entry: { kind: "skipped_special", detail: code ?? "stat failed" } };
        }
        const classified = classifyStatForCapture(stat, limits);
        if (classified.kind === "entry") {
          return {
            kind: "done",
            entry: classified.entry,
            ...(classified.warningDetail ? { warning: `${relPath} (${classified.warningDetail})` } : {}),
          };
        }
        if (classified.kind === "symlink") {
          try {
            return { kind: "done", entry: { kind: "symlink", target: await NodeFS.promises.readlink(absPath) } };
          } catch {
            return {
              kind: "done",
              entry: { kind: "skipped_special", detail: "unreadable symlink", identity: classified.identity },
            };
          }
        }
        if (stat.size <= CAPTURE_CONCURRENT_READ_MAX_BYTES) {
          return { kind: "read_small", absPath, stat };
        }
        return { kind: "read_large", absPath, stat };
      }),
    );

    // Step 2: read small files concurrently only while within the remaining turn byte budget
    // (bounded: <= 32 * 256 KiB, O_NOFOLLOW + fstat identity verified + bounded read).
    const smallReads = new Map<number, BoundedReadResult>();
    const smallIndices: Array<number> = [];
    let projectedTurnBytes = budget.turnBytesUsed;
    for (let i = 0; i < preps.length; i += 1) {
      const prep = preps[i]!;
      if (prep.kind !== "read_small") continue;
      if (projectedTurnBytes + prep.stat.size > limits.maxTurnBytes) {
        if (stopOnBudgetExceeded) return { budgetExceeded: true };
        continue;
      }
      projectedTurnBytes += prep.stat.size;
      smallIndices.push(i);
    }
    if (smallIndices.length > 0) {
      const smallMaxBytes = Math.min(limits.maxFileBytes, CAPTURE_CONCURRENT_READ_MAX_BYTES);
      await Promise.all(
        smallIndices.map(async (idx) => {
          const prep = preps[idx] as Extract<AsyncCapturePrep, { readonly kind: "read_small" }>;
          smallReads.set(
            idx,
            await readRegularFileNoFollowBounded(prep.absPath, prep.stat, smallMaxBytes, limits.maxFileBytes),
          );
        }),
      );
    }

    // Step 3: commit batch in deterministic order, reading large files sequentially with budget checks.
    for (let i = 0; i < batch.length; i += 1) {
      const { relPath } = batch[i]!;
      const prep = preps[i]!;
      if (prep.kind === "done") {
        entries.set(relPath, prep.entry);
        if (prep.warning) captureWarnings.push(prep.warning);
        continue;
      }

      const { stat } = prep;
      const baseIdentity: SkippedFileIdentity = { dev: stat.dev, ino: stat.ino, size: stat.size };
      if (budget.turnBytesUsed + stat.size > limits.maxTurnBytes) {
        if (stopOnBudgetExceeded) return { budgetExceeded: true };
        entries.set(relPath, { kind: "skipped_budget", size: stat.size, identity: baseIdentity });
        captureWarnings.push(`${relPath} (snapshot memory budget exceeded)`);
        continue;
      }

      const readRes: BoundedReadResult =
        prep.kind === "read_small"
          ? (smallReads.get(i) ??
            (await readRegularFileNoFollowBounded(
              prep.absPath,
              stat,
              Math.min(limits.maxFileBytes, CAPTURE_CONCURRENT_READ_MAX_BYTES),
              limits.maxFileBytes,
            )))
          : await readRegularFileNoFollowBounded(prep.absPath, stat, limits.maxFileBytes, limits.maxFileBytes);

      if (readRes.kind === "special") {
        entries.set(relPath, { kind: "skipped_special", detail: readRes.detail, identity: readRes.identity });
        continue;
      }
      if (readRes.kind === "too_large") {
        entries.set(relPath, { kind: "skipped_too_large", size: readRes.size, identity: readRes.identity });
        captureWarnings.push(`${relPath} (exceeds size limit)`);
        continue;
      }

      const { content, identity: actualIdentity } = readRes;
      if (budget.turnBytesUsed + content.length > limits.maxTurnBytes) {
        if (stopOnBudgetExceeded) return { budgetExceeded: true };
        entries.set(relPath, { kind: "skipped_budget", size: content.length, identity: actualIdentity });
        captureWarnings.push(`${relPath} (snapshot memory budget exceeded)`);
        continue;
      }
      const hash = blobs.put(content);
      if (hash === null) {
        if (stopOnBudgetExceeded) return { budgetExceeded: true };
        entries.set(relPath, { kind: "skipped_budget", size: content.length, identity: actualIdentity });
        captureWarnings.push(`${relPath} (snapshot memory budget exceeded)`);
        continue;
      }
      budget.turnBytesUsed += content.length;
      entries.set(relPath, { kind: "file", blobHash: hash, mode: stat.mode & 0o777, size: content.length });
    }

    if (start + CAPTURE_BATCH_SIZE < items.length) {
      await yieldToEventLoop();
      // Revalidate parent directories after yielding in case a directory was swapped for a symlink.
      verifiedDirs.clear();
    }
  }

  return { budgetExceeded: false };
}

function normalizeUserPath(rawPath: string, cwd: string): string | null {
  const trimmed = rawPath.trim();
  if (!trimmed || trimmed.includes("\0") || /^[a-z]+:\/\//iu.test(trimmed)) return null;
  if (trimmed === "~") return NodePath.resolve(NodeOS.homedir());
  if (trimmed.startsWith("~/")) return NodePath.resolve(NodeOS.homedir(), trimmed.slice(2));
  return NodePath.resolve(cwd, trimmed);
}

/** Strict inverse string replacement: only succeeds when `newStr` occurs uniquely in `currentText`. */
export function invertExactReplace(currentText: string, oldStr: string, newStr: string): string | null {
  if (newStr.length === 0) return null;
  const first = currentText.indexOf(newStr);
  if (first === -1) return null;
  const second = currentText.indexOf(newStr, first + 1);
  if (second !== -1) return null;
  return currentText.slice(0, first) + oldStr + currentText.slice(first + newStr.length);
}

interface ParsedHunk {
  readonly newStart: number;
  readonly preLines: Array<string>;
  readonly postLines: Array<string>;
}

/**
 * Strictly inverts a unified diff against `currentText`. Verifies every context and added line
 * matches before replacing with removed lines. Returns `null` if any hunk does not match cleanly.
 */
export function invertUnifiedDiff(currentText: string, diffStr: string): string | null {
  const rawLines = diffStr.replaceAll("\r\n", "\n").split("\n");
  const hunks: Array<ParsedHunk> = [];
  let i = 0;
  while (i < rawLines.length) {
    const line = rawLines[i]!;
    const match = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@/u.exec(line);
    if (!match) {
      i += 1;
      continue;
    }
    const newStart = Number.parseInt(match[1]!, 10);
    const preLines: Array<string> = [];
    const postLines: Array<string> = [];
    i += 1;
    while (i < rawLines.length) {
      const l = rawLines[i]!;
      if (l.startsWith("@@ ") || l.startsWith("diff --git ")) break;
      if (l.startsWith("\\ No newline at end of file")) {
        i += 1;
        continue;
      }
      if (l.startsWith(" ")) {
        const text = l.slice(1);
        preLines.push(text);
        postLines.push(text);
      } else if (l.startsWith("+")) {
        postLines.push(l.slice(1));
      } else if (l.startsWith("-")) {
        preLines.push(l.slice(1));
      } else if (l === "" && i === rawLines.length - 1) {
        break;
      } else {
        return null;
      }
      i += 1;
    }
    hunks.push({ newStart, preLines, postLines });
  }
  if (hunks.length === 0) return null;

  const hasTrailingNewline = currentText.endsWith("\n");
  const body = hasTrailingNewline ? currentText.slice(0, -1) : currentText;
  const lines = body.length === 0 && !hasTrailingNewline ? [] : body.split("\n");

  const sorted = [...hunks].sort((a, b) => b.newStart - a.newStart);
  for (const hunk of sorted) {
    const postLen = hunk.postLines.length;
    const expectedIdx = hunk.newStart === 0 ? 0 : Math.max(0, hunk.newStart - 1);
    const matchesAt = (idx: number): boolean => {
      if (idx < 0 || idx + postLen > lines.length) return false;
      for (let k = 0; k < postLen; k += 1) {
        if (lines[idx + k] !== hunk.postLines[k]) return false;
      }
      return true;
    };
    let targetIdx = -1;
    if (matchesAt(expectedIdx)) {
      targetIdx = expectedIdx;
    } else if (postLen > 0) {
      let found = -1;
      for (let idx = 0; idx <= lines.length - postLen; idx += 1) {
        if (matchesAt(idx)) {
          if (found !== -1) return null;
          found = idx;
        }
      }
      targetIdx = found;
    }
    if (targetIdx === -1) return null;
    lines.splice(targetIdx, postLen, ...hunk.preLines);
  }
  if (lines.length === 0) return "";
  return lines.join("\n") + (hasTrailingNewline ? "\n" : "");
}

type MutationOutcome =
  | { readonly kind: "unchanged" }
  | { readonly kind: "modified" }
  | { readonly kind: "recreated" }
  | { readonly kind: "removed" }
  | { readonly kind: "conflict"; readonly reason: string };

function safeRemoveFileAndEmptyParents(absPath: string, stopAtDir: string | null): MutationOutcome {
  let stat: NodeFS.Stats;
  try {
    stat = NodeFS.lstatSync(absPath);
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === "ENOENT") return { kind: "unchanged" };
    throw err;
  }
  if (stat.isDirectory()) {
    return { kind: "conflict", reason: "conflicting directory (refusing recursive removal)" };
  }
  if (!stat.isFile() && !stat.isSymbolicLink()) {
    return { kind: "conflict", reason: "conflicting special file (refusing removal)" };
  }
  NodeFS.unlinkSync(absPath);
  if (stopAtDir) {
    const resolvedStop = NodePath.resolve(stopAtDir);
    let dir = NodePath.dirname(NodePath.resolve(absPath));
    while (dir !== resolvedStop && dir !== NodePath.dirname(dir) && dir.startsWith(resolvedStop + NodePath.sep)) {
      try {
        const st = NodeFS.lstatSync(dir);
        if (st.isSymbolicLink() || !st.isDirectory()) break;
        if (NodeFS.readdirSync(dir).length > 0) break;
        NodeFS.rmdirSync(dir);
        dir = NodePath.dirname(dir);
      } catch {
        break;
      }
    }
  }
  return { kind: "removed" };
}

/**
 * Atomically replaces a regular file via a temp file + rename so hardlinks are never mutated in-place,
 * symlinks are never followed, and conflicting directories or special files are refused.
 */
function safeWriteFileBytesAtomic(absPath: string, content: Buffer, mode: number): MutationOutcome {
  let existed = false;
  try {
    const stat = NodeFS.lstatSync(absPath);
    existed = true;
    if (stat.isDirectory()) {
      return { kind: "conflict", reason: "conflicting directory (refusing recursive removal)" };
    }
    if (!stat.isFile() && !stat.isSymbolicLink()) {
      return { kind: "conflict", reason: "conflicting special file (refusing overwrite)" };
    }
    if (stat.isFile()) {
      const current = NodeFS.readFileSync(absPath);
      if (current.equals(content) && (stat.mode & 0o111) === (mode & 0o111)) {
        return { kind: "unchanged" };
      }
    }
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
  }

  const dir = NodePath.dirname(absPath);
  NodeFS.mkdirSync(dir, { recursive: true });
  const tmpPath = NodePath.join(dir, `.eixo-rb-${process.pid}-${NodeCrypto.randomUUID().slice(0, 8)}.tmp`);
  try {
    NodeFS.writeFileSync(tmpPath, content, { flag: "wx", mode });
    try {
      NodeFS.chmodSync(tmpPath, mode);
    } catch {}
    NodeFS.renameSync(tmpPath, absPath);
  } catch (err) {
    try {
      NodeFS.unlinkSync(tmpPath);
    } catch {}
    throw err;
  }
  return existed ? { kind: "modified" } : { kind: "recreated" };
}

function safeWriteSymlinkAtomic(absPath: string, target: string): MutationOutcome {
  let existed = false;
  try {
    const stat = NodeFS.lstatSync(absPath);
    existed = true;
    if (stat.isDirectory()) {
      return { kind: "conflict", reason: "conflicting directory (refusing recursive removal)" };
    }
    if (!stat.isFile() && !stat.isSymbolicLink()) {
      return { kind: "conflict", reason: "conflicting special file (refusing overwrite)" };
    }
    if (stat.isSymbolicLink() && NodeFS.readlinkSync(absPath) === target) {
      return { kind: "unchanged" };
    }
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
  }
  const dir = NodePath.dirname(absPath);
  NodeFS.mkdirSync(dir, { recursive: true });
  const tmpPath = NodePath.join(dir, `.eixo-rb-sym-${process.pid}-${NodeCrypto.randomUUID().slice(0, 8)}.tmp`);
  try {
    NodeFS.symlinkSync(target, tmpPath);
    NodeFS.renameSync(tmpPath, absPath);
  } catch (err) {
    try {
      NodeFS.unlinkSync(tmpPath);
    } catch {}
    throw err;
  }
  return existed ? { kind: "modified" } : { kind: "recreated" };
}

/** Extracts file paths from Claude SDK `canUseTool` inputs for pre-edit capture. */
export function claudeEditPathsFromToolInput(toolName: string, input: Record<string, unknown>): Array<string> {
  const normalized = toolName.toLowerCase();
  if (!["write", "edit", "multiedit", "notebookedit"].includes(normalized)) return [];
  const candidates = [input.file_path, input.notebook_path, input.path];
  return candidates.filter((v): v is string => typeof v === "string" && v.trim().length > 0);
}

/** Per-session snapshot store and rollback executor. */
export class SessionFileRollbackStore {
  readonly #cwd: string;
  readonly #limits: ResolvedLimits;
  readonly #blobs: BlobStore;
  readonly #snapshots = new Map<number, TurnSnapshot>();

  constructor(cwd: string, limits?: FileRollbackLimits) {
    this.#cwd = NodePath.resolve(cwd);
    this.#limits = resolveLimits(limits);
    this.#blobs = new BlobStore(this.#limits.maxSessionBytes);
  }

  get blobBytes(): number {
    return this.#blobs.totalBytes;
  }

  get capturedTurns(): Array<number> {
    return [...this.#snapshots.keys()].sort((a, b) => a - b);
  }

  get retainedEntryCount(): number {
    let total = 0;
    for (const snap of this.#snapshots.values()) {
      total += snapshotEntryCount(snap);
    }
    return total;
  }

  /** Captures the pre-turn state of the workspace before `uiTurn` starts. */
  async captureBeforeTurn(
    uiTurn: number,
    options: { readonly deferCommit?: boolean } = {},
  ): Promise<TurnSnapshot> {
    const deferCommit = options.deferCommit === true;
    if (!deferCommit) {
      for (const key of [...this.#snapshots.keys()]) {
        if (key >= uiTurn) this.#snapshots.delete(key);
      }
    }

    const entries = new Map<string, CapturedEntry>();
    const captureWarnings: Array<string> = [];
    const budget = { turnBytesUsed: 0 };

    const makeUnavailable = (rootDir: string, reason: string): TurnSnapshot => ({
      uiTurn,
      capturedAtMs: Date.now(),
      mode: "unavailable",
      rootDir,
      rootIdentity: getRootIdentity(rootDir),
      headCommit: null,
      externalIgnoreFingerprint: null,
      entries: new Map(),
      unavailableReason: reason,
      captureWarnings: [],
      turnBytesUsed: 0,
      outsideEdits: [],
      ignoredInsideEdits: [],
      stagedPreSnapshots: new Map(),
      preCapturedPaths: new Set(),
      observedItemIds: new Set(),
      outsideMetadataOverflow: false,
    });

    const detected = await detectGitRoot(this.#cwd);
    let snapshot: TurnSnapshot;

    if (detected.kind === "error") {
      snapshot = makeUnavailable(this.#cwd, detected.detail);
    } else if (detected.kind === "git") {
      const gitRoot = detected.rootDir;
      const rootIdentity = getRootIdentity(gitRoot);
      const [headRes, statusRes, externalIgnoreFingerprint] = await Promise.all([
        getGitHead(gitRoot),
        listGitStatusPaths(gitRoot),
        fingerprintExternalIgnoreRules(gitRoot),
      ]);
      if (!rootIdentity) {
        snapshot = makeUnavailable(gitRoot, `Workspace root is not accessible: ${gitRoot}`);
      } else if (headRes.kind === "error") {
        snapshot = makeUnavailable(gitRoot, headRes.detail);
      } else if (!statusRes.ok) {
        snapshot = makeUnavailable(gitRoot, statusRes.detail);
      } else {
        const effectiveEntryCap = Math.min(this.#limits.maxTurnEntries, this.#limits.maxSessionEntries);
        const safeItems: Array<{ readonly relPath: string; readonly absPath: string }> = [];
        let exceededEntryCap = false;
        for (const relPath of statusRes.paths) {
          if (!isSafeRepoRelativePath(relPath)) continue;
          if (safeItems.length >= effectiveEntryCap) {
            exceededEntryCap = true;
            break;
          }
          safeItems.push({ relPath, absPath: NodePath.join(gitRoot, ...relPath.split("/")) });
        }
        if (exceededEntryCap) {
          snapshot = makeUnavailable(
            gitRoot,
            `Git workspace has more than ${effectiveEntryCap} modified/untracked files, exceeding the safe per-turn snapshot limit (${effectiveEntryCap}).`,
          );
        } else {
          await capturePathsBatched({
            rootDir: gitRoot,
            items: safeItems,
            blobs: this.#blobs,
            limits: this.#limits,
            budget,
            entries,
            captureWarnings,
            stopOnBudgetExceeded: false,
          });
          snapshot = {
            uiTurn,
            capturedAtMs: Date.now(),
            mode: "git",
            rootDir: gitRoot,
            rootIdentity,
            headCommit: headRes.kind === "commit" ? headRes.sha : null,
            externalIgnoreFingerprint,
            entries,
            captureWarnings,
            turnBytesUsed: budget.turnBytesUsed,
            outsideEdits: [],
            ignoredInsideEdits: [],
            stagedPreSnapshots: new Map(),
            preCapturedPaths: new Set(),
            observedItemIds: new Set(),
            outsideMetadataOverflow: false,
          };
        }
      }
    } else {
      const unsafeReason = isUnsafeNonGitRoot(this.#cwd);
      const rootIdentity = getRootIdentity(this.#cwd);
      const resolvedCwd = rootIdentity?.realPath ?? this.#cwd;
      if (unsafeReason !== null) {
        snapshot = makeUnavailable(resolvedCwd, unsafeReason);
      } else if (!rootIdentity) {
        snapshot = makeUnavailable(resolvedCwd, `Workspace directory is not accessible: ${resolvedCwd}`);
      } else {
        const effectiveNonGitMaxFiles = Math.min(
          this.#limits.maxNonGitFiles,
          this.#limits.maxTurnEntries,
          this.#limits.maxSessionEntries,
        );
        const walk = await walkNonGitFilesAsync(resolvedCwd, effectiveNonGitMaxFiles);
        if (!walk.ok) {
          snapshot = makeUnavailable(resolvedCwd, walk.reason);
        } else {
          const safeItems: Array<{ readonly relPath: string; readonly absPath: string }> = [];
          for (const absPath of walk.files) {
            const relPath = toPosixRelative(resolvedCwd, absPath);
            if (!isSafeRepoRelativePath(relPath)) continue;
            safeItems.push({ relPath, absPath });
          }
          const { budgetExceeded } = await capturePathsBatched({
            rootDir: resolvedCwd,
            items: safeItems,
            blobs: this.#blobs,
            limits: this.#limits,
            budget,
            entries,
            captureWarnings,
            stopOnBudgetExceeded: true,
          });
          snapshot = budgetExceeded
            ? makeUnavailable(resolvedCwd, "Non-git workspace exceeds safe snapshot byte budget.")
            : {
                uiTurn,
                capturedAtMs: Date.now(),
                mode: "nongit",
                rootDir: resolvedCwd,
                rootIdentity,
                headCommit: null,
                externalIgnoreFingerprint: null,
                entries,
                captureWarnings,
                turnBytesUsed: budget.turnBytesUsed,
                outsideEdits: [],
                ignoredInsideEdits: [],
                stagedPreSnapshots: new Map(),
                preCapturedPaths: new Set(),
                observedItemIds: new Set(),
                outsideMetadataOverflow: false,
              };
        }
      }
    }

    if (!deferCommit) {
      this.commitCapturedTurn(snapshot);
    }
    return snapshot;
  }

  /** Commits a prepared snapshot returned by `captureBeforeTurn(uiTurn, { deferCommit: true })`. */
  commitCapturedTurn(snapshot: TurnSnapshot): void {
    for (const key of [...this.#snapshots.keys()]) {
      if (key >= snapshot.uiTurn) this.#snapshots.delete(key);
    }
    this.#snapshots.set(snapshot.uiTurn, snapshot);
    this.#evictOldTurns();
    this.#gcBlobs();
  }

  /**
   * Discards a prepared (or committed) snapshot by identity so a stale/rejected capture
   * cannot overwrite or evict a newer turn's snapshot.
   */
  discardPreparedTurn(snapshot?: TurnSnapshot): void {
    if (snapshot && this.#snapshots.get(snapshot.uiTurn) === snapshot) {
      this.#snapshots.delete(snapshot.uiTurn);
    }
    this.#gcBlobs();
  }

  #tryReserveTurnMetadata(snap: TurnSnapshot, slots: number, isOutside: boolean): boolean {
    const effectiveTurnCap = Math.min(this.#limits.maxTurnEntries, this.#limits.maxSessionEntries);
    if (snapshotEntryCount(snap) + slots > effectiveTurnCap) {
      if (isOutside) snap.outsideMetadataOverflow = true;
      return false;
    }
    return true;
  }

  #enforceSessionMetadataCap(): void {
    if (this.retainedEntryCount > this.#limits.maxSessionEntries) {
      this.#evictOldTurns();
      this.#gcBlobs();
    }
  }

  /**
   * Captures pre-edit state into a staging area before an approval decision completes.
   * Call `commitStagedPreEditPaths` if allowed or `discardStagedPreEditPaths` if denied so merely
   * proposed/denied edits are never restored.
   */
  stagePreEditPaths(uiTurn: number, rawPaths: ReadonlyArray<string>): void {
    const snap = this.#snapshots.get(uiTurn);
    if (!snap) return;
    let added = false;
    for (const raw of rawPaths) {
      const absPath = normalizeUserPath(raw, this.#cwd);
      if (!absPath || hasGitSegment(absPath)) continue;
      if (snap.preCapturedPaths.has(absPath) || snap.stagedPreSnapshots.has(absPath)) continue;
      const inside = isInside(absPath, snap.rootDir);
      if (inside && snap.mode === "nongit") continue;
      if (!this.#tryReserveTurnMetadata(snap, 1, !inside)) continue;
      if (inside && snap.mode === "git") {
        const rel = toPosixRelative(snap.rootDir, absPath);
        if (snap.entries.has(rel)) continue;
        if (verifyNoSymlinkAncestorsBelow(absPath, snap.rootDir) !== null) continue;
        const canonicalParent = resolveCanonicalParent(absPath);
        if (!canonicalParent) continue;
        const entry = capturePathEntry(absPath, this.#blobs, this.#limits, snap);
        snap.stagedPreSnapshots.set(absPath, { absPath, canonicalParent, inside: true, entry });
        added = true;
        continue;
      }
      const canonicalParent = resolveCanonicalParent(absPath);
      if (!canonicalParent) continue;
      const entry = capturePathEntry(absPath, this.#blobs, this.#limits, snap);
      snap.stagedPreSnapshots.set(absPath, { absPath, canonicalParent, inside: false, entry });
      added = true;
    }
    if (added) this.#enforceSessionMetadataCap();
  }

  /** Commits staged pre-edit snapshots once the edit tool is actually allowed to execute. */
  commitStagedPreEditPaths(uiTurn: number, rawPaths: ReadonlyArray<string>): void {
    const snap = this.#snapshots.get(uiTurn);
    if (!snap) return;
    for (const raw of rawPaths) {
      const absPath = normalizeUserPath(raw, this.#cwd);
      if (!absPath) continue;
      const staged = snap.stagedPreSnapshots.get(absPath);
      if (!staged) continue;
      snap.stagedPreSnapshots.delete(absPath);
      if (snap.preCapturedPaths.has(absPath)) continue;
      snap.preCapturedPaths.add(absPath);
      const rec: OutsideEditRecord = {
        kind: "pre_snapshot",
        absPath: staged.absPath,
        canonicalParent: staged.canonicalParent,
        entry: staged.entry,
      };
      if (staged.inside) snap.ignoredInsideEdits.push(rec);
      else snap.outsideEdits.push(rec);
    }
  }

  /** Discards staged pre-edit snapshots when a tool call is denied. */
  discardStagedPreEditPaths(uiTurn: number, rawPaths: ReadonlyArray<string>): void {
    const snap = this.#snapshots.get(uiTurn);
    if (!snap) return;
    let removed = false;
    for (const raw of rawPaths) {
      const absPath = normalizeUserPath(raw, this.#cwd);
      if (absPath && snap.stagedPreSnapshots.delete(absPath)) removed = true;
    }
    if (removed) this.#gcBlobs();
  }

  /** Convenience: captures and immediately commits pre-edit snapshots for an already-allowed edit tool. */
  recordPreEditPaths(uiTurn: number, rawPaths: ReadonlyArray<string>): void {
    this.stagePreEditPaths(uiTurn, rawPaths);
    this.commitStagedPreEditPaths(uiTurn, rawPaths);
  }

  /** Records a completed `file_change` turn item for outside-repo inverse edit recovery. */
  recordObservedFileChange(
    uiTurn: number,
    item: Extract<OrchestrationV2TurnItem, { readonly type: "file_change" }>,
  ): void {
    const snap = this.#snapshots.get(uiTurn);
    if (!snap) return;
    if (snap.observedItemIds.has(item.id)) return;

    const targets: Array<{ readonly rawPath: string; readonly operation?: string | undefined }> = [];
    if (item.changes && item.changes.length > 0) {
      for (const ch of item.changes) {
        targets.push({ rawPath: ch.path, operation: ch.operation });
        if (ch.oldPath) targets.push({ rawPath: ch.oldPath, operation: "delete" });
      }
    } else if (item.fileName) {
      targets.push({ rawPath: item.fileName, operation: item.operation });
    }

    const touchesOutside = targets.some((t) => {
      const abs = normalizeUserPath(t.rawPath, this.#cwd);
      return abs !== null && !hasGitSegment(abs) && !isInside(abs, snap.rootDir);
    });
    if (!this.#tryReserveTurnMetadata(snap, 1, touchesOutside)) return;
    snap.observedItemIds.add(item.id);

    for (const target of targets) {
      const absPath = normalizeUserPath(target.rawPath, this.#cwd);
      if (!absPath || hasGitSegment(absPath)) continue;

      // If a pre-edit hook staged this path (e.g. Antigravity `ask` that the user approved), promote it now
      // and fall through so outside-repo pre-snapshots record their expected post-edit fingerprint.
      if (snap.stagedPreSnapshots.has(absPath)) {
        this.commitStagedPreEditPaths(uiTurn, [absPath]);
      }

      if (isInside(absPath, snap.rootDir)) continue;
      if (snap.preCapturedPaths.has(absPath)) {
        // Record the expected post-edit state so rollback can verify no later independent edit occurred.
        const post = capturePostEditFingerprint(absPath, this.#limits.maxFileBytes);
        for (let idx = snap.outsideEdits.length - 1; idx >= 0; idx -= 1) {
          const existing = snap.outsideEdits[idx]!;
          if (existing.kind === "pre_snapshot" && existing.absPath === absPath) {
            existing.expectedPost = post;
            break;
          }
        }
        continue;
      }

      if (!this.#tryReserveTurnMetadata(snap, 1, true)) continue;

      const canonicalParent = resolveCanonicalParent(absPath);
      if (!canonicalParent) {
        snap.outsideEdits.push({
          kind: "unrecoverable",
          absPath,
          reason: "outside-repo path has an unsafe or unresolvable parent directory",
        });
        continue;
      }

      const op = (target.operation ?? item.operation ?? "").toLowerCase();
      if (op === "create" || op === "add" || op === "created") {
        const expectedPost = capturePostEditFingerprint(absPath, this.#limits.maxFileBytes);
        snap.outsideEdits.push({ kind: "inverse_created", absPath, canonicalParent, expectedPost });
        continue;
      }
      if (
        targets.length === 1 &&
        typeof item.oldStr === "string" &&
        typeof item.newStr === "string" &&
        item.newStr.length > 0 &&
        item.oldStr !== item.newStr
      ) {
        const bytes = Buffer.byteLength(item.oldStr, "utf8") + Buffer.byteLength(item.newStr, "utf8");
        if (bytes > this.#limits.maxFileBytes || snap.turnBytesUsed + bytes > this.#limits.maxTurnBytes) {
          snap.outsideEdits.push({
            kind: "unrecoverable",
            absPath,
            reason: "inverse edit exceeds per-turn snapshot byte budget",
          });
        } else {
          snap.turnBytesUsed += bytes;
          snap.outsideEdits.push({
            kind: "inverse_replace",
            absPath,
            canonicalParent,
            oldStr: item.oldStr,
            newStr: item.newStr,
          });
        }
        continue;
      }
      if (targets.length === 1 && typeof item.diffStr === "string" && item.diffStr.includes("@@ ")) {
        const bytes = Buffer.byteLength(item.diffStr, "utf8");
        if (bytes > this.#limits.maxFileBytes || snap.turnBytesUsed + bytes > this.#limits.maxTurnBytes) {
          snap.outsideEdits.push({
            kind: "unrecoverable",
            absPath,
            reason: "inverse diff exceeds per-turn snapshot byte budget",
          });
        } else {
          snap.turnBytesUsed += bytes;
          snap.outsideEdits.push({
            kind: "inverse_diff",
            absPath,
            canonicalParent,
            diffStr: item.diffStr,
          });
        }
        continue;
      }
      snap.outsideEdits.push({
        kind: "unrecoverable",
        absPath,
        reason: op === "delete" || op === "remove"
          ? "file was deleted outside the repository without a pre-edit snapshot"
          : "edit outside the repository has no pre-edit snapshot or invertible diff",
      });
    }
    this.#enforceSessionMetadataCap();
  }

  /** Discards the snapshot for a turn whose start failed before the provider ran. */
  discardTurn(uiTurn: number): void {
    if (this.#snapshots.delete(uiTurn)) {
      this.#gcBlobs();
    }
  }

  /** Prunes snapshots at or after `fromUiTurn`. */
  pruneFromTurn(fromUiTurn: number): void {
    let changed = false;
    for (const key of [...this.#snapshots.keys()]) {
      if (key >= fromUiTurn) {
        this.#snapshots.delete(key);
        changed = true;
      }
    }
    if (changed) this.#gcBlobs();
  }

  #findMissingOrReplacedSkippedPaths(snap: TurnSnapshot): Array<string> {
    const missingOrReplaced: Array<string> = [];
    for (const [relPath, entry] of snap.entries) {
      if (entry.kind === "file") {
        if (!this.#blobs.get(entry.blobHash)) missingOrReplaced.push(relPath);
        continue;
      }
      if (
        entry.kind !== "skipped_too_large" &&
        entry.kind !== "skipped_budget" &&
        entry.kind !== "skipped_special"
      ) {
        continue;
      }
      const absPath = NodePath.join(snap.rootDir, ...relPath.split("/"));
      let stat: NodeFS.Stats;
      try {
        stat = NodeFS.lstatSync(absPath);
      } catch {
        missingOrReplaced.push(relPath);
        continue;
      }
      if (entry.kind === "skipped_too_large" || entry.kind === "skipped_budget") {
        if (
          !stat.isFile() ||
          (entry.identity &&
            (stat.dev !== entry.identity.dev ||
              stat.ino !== entry.identity.ino ||
              stat.size !== entry.identity.size))
        ) {
          missingOrReplaced.push(relPath);
        }
      } else if (
        entry.identity &&
        (stat.dev !== entry.identity.dev || stat.ino !== entry.identity.ino)
      ) {
        missingOrReplaced.push(relPath);
      }
    }
    return missingOrReplaced;
  }

  async #discoverGitCandidates(
    snap: TurnSnapshot,
    currentHead: string | null,
    statusPaths: ReadonlySet<string>,
  ): Promise<
    | { readonly ok: true; readonly headMoved: boolean; readonly safeCandidates: Array<string> }
    | { readonly ok: false; readonly detail: string }
  > {
    const headMoved = snap.headCommit !== currentHead;
    const candidates = new Set<string>(snap.entries.keys());
    for (const p of statusPaths) candidates.add(p);

    if (snap.headCommit !== null && headMoved) {
      const diffRes = await listGitDiffFromCommit(snap.rootDir, snap.headCommit);
      if (!diffRes.ok) return { ok: false, detail: diffRes.detail };
      for (const p of diffRes.paths) candidates.add(p);
    } else if (snap.headCommit === null && currentHead !== null) {
      const trackedRes = await listGitTrackedFiles(snap.rootDir);
      if (!trackedRes.ok) return { ok: false, detail: trackedRes.detail };
      for (const p of trackedRes.paths) candidates.add(p);
    }
    return {
      ok: true,
      headMoved,
      safeCandidates: [...candidates].filter(isSafeRepoRelativePath),
    };
  }

  async #preflightWorkspace(targetUiTurn: number): Promise<
    | { readonly ok: false; readonly message: string }
    | {
        readonly ok: true;
        readonly snap: TurnSnapshot;
        readonly gitState?: {
          readonly currentHead: string | null;
          readonly statusPaths: Set<string>;
          readonly externalIgnoreUncertain: boolean;
          readonly headMoved?: boolean;
          readonly safeCandidates?: Array<string>;
          readonly treeEntries?: Map<string, GitTreeEntry>;
        };
      }
  > {
    const snap = this.#snapshots.get(targetUiTurn);
    if (!snap) {
      return {
        ok: false,
        message: `File rollback unavailable: no pre-turn snapshot was captured for turn ${targetUiTurn} (it may predate this daemon session or have been evicted).`,
      };
    }
    if (snap.mode === "unavailable") {
      return {
        ok: false,
        message: `File rollback unavailable: ${snap.unavailableReason ?? "workspace snapshot could not be captured."}`,
      };
    }
    const rootErr = verifyRootIdentity(snap.rootDir, snap.rootIdentity);
    if (rootErr) {
      return { ok: false, message: `File rollback unavailable: ${rootErr}` };
    }

    // Fast conservative guard: if any pre-turn skipped file is now missing or replaced,
    // it may have been renamed onto a new path OR onto an existing tracked/dirty/non-git file,
    // so refuse rollback before conversation mutation or any file write/deletion.
    const missingOrReplacedSkipped = this.#findMissingOrReplacedSkippedPaths(snap);
    if (missingOrReplacedSkipped.length > 0) {
      return {
        ok: false,
        message: formatSkippedSourceMissingRefusal(missingOrReplacedSkipped),
      };
    }

    if (snap.mode === "git") {
      const detected = await detectGitRoot(snap.rootDir);
      if (detected.kind !== "git" || detected.rootDir !== snap.rootDir) {
        const found = detected.kind === "git" ? detected.rootDir : detected.kind === "error" ? detected.detail : "none";
        return {
          ok: false,
          message: `File rollback unavailable: git repository root changed (expected ${snap.rootDir}, found ${found}).`,
        };
      }
      const [headRes, statusRes, currentIgnoreFp] = await Promise.all([
        getGitHead(snap.rootDir),
        listGitStatusPaths(snap.rootDir),
        fingerprintExternalIgnoreRules(snap.rootDir),
      ]);
      if (headRes.kind === "error") {
        return { ok: false, message: `File rollback unavailable: ${headRes.detail}` };
      }
      if (!statusRes.ok) {
        return { ok: false, message: `File rollback unavailable: ${statusRes.detail}` };
      }

      const currentHead = headRes.kind === "commit" ? headRes.sha : null;
      const externalIgnoreUncertain = externalIgnoreRulesChanged(snap.externalIgnoreFingerprint, currentIgnoreFp);

      // Fast path: when external ignore rules are unchanged (and no skipped source is missing/replaced),
      // skip extra diff/ls-tree candidate discovery in preflight.
      if (!externalIgnoreUncertain) {
        return {
          ok: true,
          snap,
          gitState: {
            currentHead,
            statusPaths: statusRes.paths,
            externalIgnoreUncertain: false,
          },
        };
      }

      // Slow path: external ignore rules changed; inspect candidate implicit deletions before allowing rollback.
      const discovered = await this.#discoverGitCandidates(snap, currentHead, statusRes.paths);
      if (!discovered.ok) {
        return { ok: false, message: `File rollback unavailable: ${discovered.detail}` };
      }
      const lookupInHead = discovered.safeCandidates.filter((p) => !snap.entries.has(p));
      let treeEntries = new Map<string, GitTreeEntry>();
      if (snap.headCommit !== null && lookupInHead.length > 0) {
        const lsRes = await batchGetGitTreeEntries(snap.rootDir, snap.headCommit, lookupInHead);
        if (!lsRes.ok) {
          return { ok: false, message: `File rollback unavailable: ${lsRes.detail}` };
        }
        treeEntries = lsRes.entries;
      }

      const implicitDeletions: Array<string> = [];
      for (const relPath of discovered.safeCandidates) {
        if (snap.entries.has(relPath) || treeEntries.has(relPath)) continue;
        const absPath = NodePath.join(snap.rootDir, ...relPath.split("/"));
        try {
          NodeFS.lstatSync(absPath);
          implicitDeletions.push(relPath);
        } catch (err) {
          if ((err as NodeJS.ErrnoException).code !== "ENOENT") implicitDeletions.push(relPath);
        }
      }
      if (implicitDeletions.length > 0) {
        return {
          ok: false,
          message: formatExternalIgnoreRefusal(implicitDeletions),
        };
      }

      return {
        ok: true,
        snap,
        gitState: {
          currentHead,
          statusPaths: statusRes.paths,
          externalIgnoreUncertain: true,
          headMoved: discovered.headMoved,
          safeCandidates: discovered.safeCandidates,
          treeEntries,
        },
      };
    }

    return { ok: true, snap };
  }

  /** Checks whether file rollback to the state before `targetUiTurn` can run safely. */
  async preflightRollback(targetUiTurn: number): Promise<FileRollbackPreflight> {
    const pre = await this.#preflightWorkspace(targetUiTurn);
    return pre.ok ? { ok: true } : { ok: false, message: pre.message };
  }

  /** Restores workspace files (and optionally tracked outside-repo files) to the state before `targetUiTurn`. */
  async rollbackToBeforeTurn(
    targetUiTurn: number,
    options: { readonly includeOutsideRepo?: boolean } = {},
  ): Promise<FileRollbackResult> {
    const preflight = await this.#preflightWorkspace(targetUiTurn);
    if (!preflight.ok) {
      return {
        ok: false,
        restored: 0,
        removed: 0,
        recreated: 0,
        outsideRestored: 0,
        outsideRemoved: 0,
        skipped: [],
        errors: [preflight.message],
        headMoved: false,
        message: preflight.message,
      };
    }

    const snap = preflight.snap;
    const includeOutside = options.includeOutsideRepo === true;
    const rolledBackSnapshots = [...this.#snapshots.values()]
      .filter((s) => s.uiTurn >= targetUiTurn)
      .sort((a, b) => a.uiTurn - b.uiTurn);

    let restored = 0;
    let removed = 0;
    let recreated = 0;
    let outsideRestored = 0;
    let outsideRemoved = 0;
    const skipped: Array<string> = [];
    const errors: Array<string> = [];
    let headMoved = false;

    const conflictingDirs = new Set<string>();
    const isInsideConflictingDir = (relPath: string): boolean => {
      for (const dir of conflictingDirs) {
        if (relPath === dir || relPath.startsWith(`${dir}/`)) return true;
      }
      return false;
    };

    const recordOutcome = (displayPath: string, outcome: MutationOutcome, isOutside: boolean): void => {
      if (outcome.kind === "modified") {
        if (isOutside) outsideRestored += 1;
        else restored += 1;
      } else if (outcome.kind === "recreated") {
        if (isOutside) outsideRestored += 1;
        else recreated += 1;
      } else if (outcome.kind === "removed") {
        if (isOutside) outsideRemoved += 1;
        else removed += 1;
      } else if (outcome.kind === "conflict") {
        if (!isOutside && outcome.reason.includes("conflicting directory")) {
          conflictingDirs.add(displayPath);
        }
        errors.push(`${displayPath}: ${outcome.reason}`);
      }
    };

    const applyCapturedEntry = (
      absPath: string,
      displayPath: string,
      entry: CapturedEntry,
      stopCleanupAt: string | null,
      isOutside: boolean,
      outsideExpectedParent: string | null,
    ): void => {
      try {
        if (entry.kind === "skipped_too_large") {
          skipped.push(`${displayPath} (exceeded pre-turn snapshot size limit)`);
          return;
        }
        if (entry.kind === "skipped_budget") {
          skipped.push(`${displayPath} (exceeded pre-turn snapshot memory budget)`);
          return;
        }
        if (entry.kind === "skipped_special") {
          skipped.push(`${displayPath} (${entry.detail})`);
          return;
        }
        // Validate ancestors and .git exclusions right before mutating.
        const pathErr = isOutside
          ? verifyOutsideParentForMutation(absPath, outsideExpectedParent ?? "")
          : verifyNoSymlinkAncestorsBelow(absPath, snap.rootDir);
        if (pathErr) {
          errors.push(`${displayPath}: ${pathErr}`);
          return;
        }
        if (entry.kind === "absent") {
          recordOutcome(displayPath, safeRemoveFileAndEmptyParents(absPath, stopCleanupAt), isOutside);
          return;
        }
        if (entry.kind === "symlink") {
          recordOutcome(displayPath, safeWriteSymlinkAtomic(absPath, entry.target), isOutside);
          return;
        }
        const buf = this.#blobs.get(entry.blobHash);
        if (!buf) {
          skipped.push(`${displayPath} (snapshot blob unavailable)`);
          return;
        }
        recordOutcome(displayPath, safeWriteFileBytesAtomic(absPath, buf, entry.mode), isOutside);
      } catch (err) {
        errors.push(`${displayPath}: ${err instanceof Error ? err.message : String(err)}`);
      }
    };

    // 1. Restore workspace files inside `snap.rootDir`.
    if (snap.mode === "git" && preflight.gitState) {
      const { currentHead, statusPaths, externalIgnoreUncertain } = preflight.gitState;
      let safeCandidates = preflight.gitState.safeCandidates;
      let gitQueryFailed = false;
      if (safeCandidates !== undefined && preflight.gitState.headMoved !== undefined) {
        headMoved = preflight.gitState.headMoved;
      } else {
        const discovered = await this.#discoverGitCandidates(snap, currentHead, statusPaths);
        if (!discovered.ok) {
          errors.push(discovered.detail);
          gitQueryFailed = true;
        } else {
          headMoved = discovered.headMoved;
          safeCandidates = discovered.safeCandidates;
        }
      }

      if (!gitQueryFailed && safeCandidates !== undefined) {
        // Collect hook-captured inside-repo paths up front so they are included in the batched
        // target-HEAD lookup even when final `git status` is clean.
        const ignoredByPath = new Map<string, Extract<OutsideEditRecord, { readonly kind: "pre_snapshot" }>>();
        for (const s of rolledBackSnapshots) {
          for (const rec of s.ignoredInsideEdits) {
            if (rec.kind === "pre_snapshot" && !ignoredByPath.has(rec.absPath)) {
              ignoredByPath.set(rec.absPath, rec);
            }
          }
        }
        const hookInsideRelPaths = new Set<string>();
        for (const absPath of ignoredByPath.keys()) {
          const rel = toPosixRelative(snap.rootDir, absPath);
          if (isSafeRepoRelativePath(rel)) hookInsideRelPaths.add(rel);
        }

        // Reuse preflight tree entries if already fetched, only querying any additional hook paths.
        const treeEntries = new Map<string, GitTreeEntry>(preflight.gitState.treeEntries ?? []);
        const lookupInHead = [
          ...new Set(
            [...safeCandidates, ...hookInsideRelPaths].filter(
              (p) => !snap.entries.has(p) && !treeEntries.has(p),
            ),
          ),
        ];

        // Batched git ls-tree lookup (fail closed on error!).
        let treeFailed = false;
        if (snap.headCommit !== null && lookupInHead.length > 0) {
          const lsRes = await batchGetGitTreeEntries(snap.rootDir, snap.headCommit, lookupInHead);
          if (!lsRes.ok) {
            errors.push(lsRes.detail);
            treeFailed = true;
          } else {
            for (const [k, v] of lsRes.entries) treeEntries.set(k, v);
          }
        }

        if (!treeFailed) {
            // Batched git cat-file --batch for all blobs needed from pre-turn HEAD.
            const neededOids: Array<string> = [];
            for (const rel of safeCandidates) {
              if (snap.entries.has(rel)) continue;
              const entry = treeEntries.get(rel);
              if (entry?.type === "blob") neededOids.push(entry.oid);
            }
            let headBlobs = new Map<string, Buffer>();
            let blobFailed = false;
            if (neededOids.length > 0) {
              const blobRes = await batchReadGitBlobs(snap.rootDir, neededOids);
              if (!blobRes.ok) {
                errors.push(blobRes.detail);
                blobFailed = true;
              } else {
                headBlobs = blobRes.blobs;
              }
            }

            if (!blobFailed) {
              // Phase A: perform all writes/recreations FIRST (including `.gitignore` files!).
              const pendingDeletions: Array<{ readonly relPath: string; readonly explicitPreAbsent: boolean }> = [];
              let ignoreRuleRestoreUncertain = false;

              for (const relPath of safeCandidates) {
                const absPath = NodePath.join(snap.rootDir, ...relPath.split("/"));
                const preEntry = snap.entries.get(relPath);
                const errBefore = errors.length;
                const skipBefore = skipped.length;
                if (preEntry !== undefined) {
                  if (preEntry.kind === "absent") {
                    pendingDeletions.push({ relPath, explicitPreAbsent: true });
                  } else {
                    applyCapturedEntry(absPath, relPath, preEntry, snap.rootDir, false, null);
                    if (isIgnoreRulePath(relPath) && (errors.length > errBefore || skipped.length > skipBefore)) {
                      ignoreRuleRestoreUncertain = true;
                    }
                  }
                  continue;
                }
                const treeEntry = treeEntries.get(relPath);
                if (treeEntry !== undefined) {
                  if (treeEntry.mode === "160000") {
                    skipped.push(`${relPath} (git submodule cannot be rolled back)`);
                    continue;
                  }
                  const blob = headBlobs.get(treeEntry.oid);
                  if (!blob) {
                    errors.push(`${relPath}: missing blob ${treeEntry.oid} from pre-turn HEAD`);
                    if (isIgnoreRulePath(relPath)) ignoreRuleRestoreUncertain = true;
                    continue;
                  }
                  const ancestorErr = verifyNoSymlinkAncestorsBelow(absPath, snap.rootDir);
                  if (ancestorErr) {
                    errors.push(`${relPath}: ${ancestorErr}`);
                    if (isIgnoreRulePath(relPath)) ignoreRuleRestoreUncertain = true;
                    continue;
                  }
                  try {
                    if (treeEntry.mode === "120000") {
                      recordOutcome(relPath, safeWriteSymlinkAtomic(absPath, blob.toString("utf8")), false);
                    } else {
                      const mode = treeEntry.mode === "100755" ? 0o755 : 0o644;
                      recordOutcome(relPath, safeWriteFileBytesAtomic(absPath, blob, mode), false);
                    }
                  } catch (err) {
                    errors.push(`${relPath}: ${err instanceof Error ? err.message : String(err)}`);
                  }
                  if (isIgnoreRulePath(relPath) && (errors.length > errBefore || skipped.length > skipBefore)) {
                    ignoreRuleRestoreUncertain = true;
                  }
                  continue;
                }
                // Not in pre-turn dirty entries and not in pre-turn HEAD -> candidate for deletion.
                pendingDeletions.push({ relPath, explicitPreAbsent: false });
              }

              // Phase B: before deleting untracked files, check whether any became visible only
              // because `.gitignore` was modified or because a preexisting ignored file was force-added.
              // Also verify which hook-captured paths (absent from target HEAD and snap.entries) are
              // genuinely ignored under the restored target rules for Phase C.
              const effectiveIgnoreUncertain = ignoreRuleRestoreUncertain || externalIgnoreUncertain;
              const implicitDeletions = pendingDeletions
                .filter((d) => !d.explicitPreAbsent && !isInsideConflictingDir(d.relPath))
                .map((d) => d.relPath);
              const phaseCCandidates = [...hookInsideRelPaths].filter(
                (rel) => !snap.entries.has(rel) && !treeEntries.has(rel) && !isInsideConflictingDir(rel),
              );
              const pathsToCheckIgnore = [...new Set([...implicitDeletions, ...phaseCCandidates])];

              let ignoredAfterRestore = new Set<string>();
              let checkIgnoreFailed = false;
              if (pathsToCheckIgnore.length > 0 && effectiveIgnoreUncertain) {
                for (const relPath of implicitDeletions) {
                  skipped.push(`${relPath} (skipped deletion because ignore rules could not be fully restored)`);
                }
              } else if (pathsToCheckIgnore.length > 0) {
                const igRes = await batchCheckIgnored(snap.rootDir, pathsToCheckIgnore);
                if (!igRes.ok) {
                  errors.push(igRes.detail);
                  checkIgnoreFailed = true;
                } else {
                  ignoredAfterRestore = igRes.ignored;
                }
              }

              if (!checkIgnoreFailed) {
                for (const { relPath, explicitPreAbsent } of pendingDeletions) {
                  if (isInsideConflictingDir(relPath)) continue;
                  if (!explicitPreAbsent && effectiveIgnoreUncertain) continue;
                  if (!explicitPreAbsent && ignoredAfterRestore.has(relPath)) {
                    // Previously ignored file (e.g. exposed by `.gitignore` edit or force-added): preserve it!
                    continue;
                  }
                  const absPath = NodePath.join(snap.rootDir, ...relPath.split("/"));
                  applyCapturedEntry(absPath, relPath, { kind: "absent" }, snap.rootDir, false, null);
                }
              }

              // Phase C: apply hook-captured bytes ONLY to paths that are verifiably ignored under
              // the restored target rules AND absent from both target HEAD and pre-turn snap.entries.
              // Ordinary tracked files and newly created non-ignored files are never overwritten by
              // mid-turn hook captures.
              if (!checkIgnoreFailed && !effectiveIgnoreUncertain) {
                for (const [absPath, rec] of ignoredByPath) {
                  const rel = toPosixRelative(snap.rootDir, absPath);
                  if (!isSafeRepoRelativePath(rel)) continue;
                  if (snap.entries.has(rel) || treeEntries.has(rel) || isInsideConflictingDir(rel)) continue;
                  if (!ignoredAfterRestore.has(rel)) continue;
                  applyCapturedEntry(absPath, rel, rec.entry, snap.rootDir, false, null);
                }
              }
            }
          }
        }
    } else if (snap.mode === "nongit") {
      const walk = await walkNonGitFilesAsync(snap.rootDir, this.#limits.maxNonGitFiles * 2);
      if (!walk.ok) {
        errors.push(`Workspace scan during rollback failed: ${walk.reason}`);
      } else {
        const currentRelPaths = new Set<string>();
        for (const absPath of walk.files) {
          const rel = toPosixRelative(snap.rootDir, absPath);
          if (isSafeRepoRelativePath(rel)) currentRelPaths.add(rel);
        }
        const candidates = new Set<string>([...snap.entries.keys(), ...currentRelPaths]);
        const nonGitDeletions: Array<string> = [];
        for (const relPath of candidates) {
          const absPath = NodePath.join(snap.rootDir, ...relPath.split("/"));
          const preEntry = snap.entries.get(relPath);
          if (preEntry === undefined || preEntry.kind === "absent") {
            nonGitDeletions.push(relPath);
            continue;
          }
          applyCapturedEntry(absPath, relPath, preEntry, snap.rootDir, false, null);
        }
        for (const relPath of nonGitDeletions) {
          if (isInsideConflictingDir(relPath)) continue;
          const absPath = NodePath.join(snap.rootDir, ...relPath.split("/"));
          applyCapturedEntry(absPath, relPath, { kind: "absent" }, snap.rootDir, false, null);
        }
      }
    }

    // 2. Outside-repository files (ONLY when `includeOutsideRepo: true`).
    const outsideRecordsByPath = new Map<string, Array<OutsideEditRecord>>();
    for (const s of rolledBackSnapshots) {
      for (const rec of s.outsideEdits) {
        const list = outsideRecordsByPath.get(rec.absPath) ?? [];
        list.push(rec);
        outsideRecordsByPath.set(rec.absPath, list);
      }
    }

    const anyOutsideOverflow = rolledBackSnapshots.some((s) => s.outsideMetadataOverflow);

    let untouchedOutsideCount = 0;
    if (!includeOutside) {
      untouchedOutsideCount = outsideRecordsByPath.size;
    } else if (anyOutsideOverflow) {
      skipped.push(
        "outside-repo files (observed edit metadata exceeded per-turn limit; refusing partial external inverse rollback)",
      );
    } else {
      for (const [absPath, records] of outsideRecordsByPath) {
        // Pre-validate the ENTIRE outside-repo chain (including pre_snapshot and inverse_created
        // post-edit verification) in memory before writing or removing anything!
        const plan = this.#planOutsideInverse(absPath, records);
        if (plan.kind === "skip") {
          skipped.push(`${absPath} (${plan.reason})`);
          continue;
        }
        if (plan.kind === "error") {
          errors.push(`${absPath}: ${plan.reason}`);
          continue;
        }
        const parentErr = verifyOutsideParentForMutation(absPath, plan.canonicalParent);
        if (parentErr) {
          errors.push(`${absPath}: ${parentErr}`);
          continue;
        }
        try {
          if (plan.kind === "remove") {
            recordOutcome(absPath, safeRemoveFileAndEmptyParents(absPath, null), true);
          } else if (plan.kind === "write") {
            recordOutcome(absPath, safeWriteFileBytesAtomic(absPath, plan.content, plan.mode), true);
          } else if (plan.kind === "symlink") {
            recordOutcome(absPath, safeWriteSymlinkAtomic(absPath, plan.target), true);
          }
        } catch (err) {
          errors.push(`${absPath}: ${err instanceof Error ? err.message : String(err)}`);
        }
      }
    }

    this.pruneFromTurn(targetUiTurn);

    const message = formatRollbackSummary({
      restored,
      removed,
      recreated,
      outsideRestored,
      outsideRemoved,
      untouchedOutsideCount,
      skipped,
      errors,
      headMoved,
    });

    return {
      ok: errors.length === 0 && skipped.length === 0,
      restored,
      removed,
      recreated,
      outsideRestored,
      outsideRemoved,
      skipped,
      errors,
      headMoved,
      message,
    };
  }

  /**
   * Simulates the entire reverse chain of outside-repo records in memory so no partial inverse write
   * is ever performed if an earlier step in the chain is ambiguous or unrecoverable.
   */
  #planOutsideInverse(
    absPath: string,
    records: ReadonlyArray<OutsideEditRecord>,
  ):
    | { readonly kind: "write"; readonly canonicalParent: string; readonly content: Buffer; readonly mode: number }
    | { readonly kind: "symlink"; readonly canonicalParent: string; readonly target: string }
    | { readonly kind: "remove"; readonly canonicalParent: string }
    | { readonly kind: "skip"; readonly reason: string }
    | { readonly kind: "error"; readonly reason: string } {
    // Check if there is an unrecoverable record before any earlier pre_snapshot.
    let state:
      | { readonly kind: "disk" }
      | { readonly kind: "text"; readonly text: string; readonly mode: number; readonly canonicalParent: string }
      | { readonly kind: "buffer"; readonly content: Buffer; readonly mode: number; readonly canonicalParent: string }
      | { readonly kind: "symlink"; readonly target: string; readonly canonicalParent: string }
      | { readonly kind: "absent"; readonly canonicalParent: string } = { kind: "disk" };

    const loadDiskText = (
      canonicalParent: string,
    ): { readonly ok: true; readonly text: string; readonly mode: number } | { readonly ok: false; readonly skip?: string; readonly error?: string } => {
      try {
        const stat = NodeFS.lstatSync(absPath);
        if (stat.isDirectory()) return { ok: false, error: "conflicting directory (refusing recursive removal)" };
        if (!stat.isFile()) return { ok: false, skip: "no longer a regular file; cannot invert edit" };
        if (stat.size > this.#limits.maxFileBytes) return { ok: false, skip: "file exceeds size limit; cannot invert edit" };
        const text = NodeFS.readFileSync(absPath, "utf8");
        void canonicalParent;
        return { ok: true, text, mode: stat.mode & 0o777 };
      } catch (err) {
        const code = (err as NodeJS.ErrnoException).code;
        if (code === "ENOENT") return { ok: false, skip: "file no longer exists; cannot invert edit" };
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      }
    };

    const fingerprintOfState = (
      cur: typeof state,
    ): PostEditFingerprint => {
      if (cur.kind === "disk") {
        return capturePostEditFingerprint(absPath, this.#limits.maxFileBytes);
      }
      if (cur.kind === "absent") return { kind: "absent" };
      if (cur.kind === "symlink") return { kind: "symlink", target: cur.target };
      const buf = cur.kind === "text" ? Buffer.from(cur.text, "utf8") : cur.content;
      const sha256 = NodeCrypto.createHash("sha256").update(buf).digest("hex");
      return { kind: "file", sha256, size: buf.length };
    };

    const verifyExpectedPost = (
      cur: typeof state,
      expectedPost: PostEditFingerprint | undefined,
      actionLabel: string,
    ): string | null => {
      if (!expectedPost) {
        return `outside-repo post-edit state was not observed; refusing to ${actionLabel} possible independent edits`;
      }
      if (expectedPost.kind === "unverified") {
        return `${expectedPost.reason}; refusing to ${actionLabel}`;
      }
      const actual = fingerprintOfState(cur);
      if (actual.kind === "unverified") {
        return `${actual.reason}; refusing to ${actionLabel}`;
      }
      if (actual.kind !== expectedPost.kind) {
        return `outside-repo file changed after agent edit; refusing to ${actionLabel}`;
      }
      if (actual.kind === "absent") return null;
      if (actual.kind === "symlink" && expectedPost.kind === "symlink") {
        return actual.target === expectedPost.target
          ? null
          : `outside-repo symlink changed after agent edit; refusing to ${actionLabel}`;
      }
      if (actual.kind === "file" && expectedPost.kind === "file") {
        return actual.sha256 === expectedPost.sha256 && actual.size === expectedPost.size
          ? null
          : `outside-repo file changed after agent edit; refusing to ${actionLabel}`;
      }
      return `outside-repo file state could not be verified; refusing to ${actionLabel}`;
    };

    const stateAlreadyMatchesEntry = (
      cur: typeof state,
      entry: Extract<CapturedEntry, { readonly kind: "absent" | "symlink" | "file" }>,
    ): boolean => {
      const actual = fingerprintOfState(cur);
      if (entry.kind === "absent") return actual.kind === "absent";
      if (entry.kind === "symlink") return actual.kind === "symlink" && actual.target === entry.target;
      if (actual.kind !== "file") return false;
      if (actual.sha256 !== entry.blobHash || actual.size !== entry.size) return false;
      if (cur.kind === "disk") {
        try {
          const st = NodeFS.lstatSync(absPath);
          return st.isFile() && (st.mode & 0o111) === (entry.mode & 0o111);
        } catch {
          return false;
        }
      }
      return true;
    };

    for (let idx = records.length - 1; idx >= 0; idx -= 1) {
      const rec = records[idx]!;
      if (rec.kind === "unrecoverable") {
        return { kind: "skip", reason: rec.reason };
      }
      if (rec.kind === "pre_snapshot") {
        const e = rec.entry;
        if (e.kind === "skipped_too_large") return { kind: "skip", reason: "exceeded pre-turn snapshot size limit" };
        if (e.kind === "skipped_budget") return { kind: "skip", reason: "exceeded pre-turn snapshot memory budget" };
        if (e.kind === "skipped_special") return { kind: "skip", reason: e.detail };
        if (e.kind === "file" && !this.#blobs.get(e.blobHash)) {
          return { kind: "skip", reason: "snapshot blob unavailable" };
        }
        if (!stateAlreadyMatchesEntry(state, e)) {
          const actionLabel = e.kind === "absent" ? "delete" : "overwrite";
          const mismatch = verifyExpectedPost(state, rec.expectedPost, actionLabel);
          if (mismatch !== null) {
            return { kind: "skip", reason: mismatch };
          }
        }
        if (e.kind === "absent") {
          state = { kind: "absent", canonicalParent: rec.canonicalParent };
        } else if (e.kind === "symlink") {
          state = { kind: "symlink", target: e.target, canonicalParent: rec.canonicalParent };
        } else {
          const buf = this.#blobs.get(e.blobHash)!;
          state = { kind: "buffer", content: buf, mode: e.mode, canonicalParent: rec.canonicalParent };
        }
        continue;
      }
      if (rec.kind === "inverse_created") {
        // Reliable evidence of creation ONLY when it is the earliest operation for this file.
        if (idx !== 0) {
          return { kind: "skip", reason: "cannot verify creation order for outside-repo file" };
        }
        const alreadyAbsent = state.kind === "disk" && fingerprintOfState(state).kind === "absent";
        if (!alreadyAbsent) {
          const mismatch = verifyExpectedPost(state, rec.expectedPost, "delete");
          if (mismatch !== null) {
            return { kind: "skip", reason: mismatch };
          }
        }
        state = { kind: "absent", canonicalParent: rec.canonicalParent };
        continue;
      }
      // `inverse_replace` or `inverse_diff`:
      let currentText: string;
      let mode: number;
      if (state.kind === "disk") {
        const loaded = loadDiskText(rec.canonicalParent);
        if (!loaded.ok) {
          return loaded.error ? { kind: "error", reason: loaded.error } : { kind: "skip", reason: loaded.skip! };
        }
        currentText = loaded.text;
        mode = loaded.mode;
      } else if (state.kind === "text") {
        currentText = state.text;
        mode = state.mode;
      } else if (state.kind === "buffer") {
        currentText = state.content.toString("utf8");
        mode = state.mode;
      } else {
        return { kind: "skip", reason: "cannot invert text edit against non-file state" };
      }
      const inverted =
        rec.kind === "inverse_replace"
          ? invertExactReplace(currentText, rec.oldStr, rec.newStr)
          : invertUnifiedDiff(currentText, rec.diffStr);
      if (inverted === null) {
        return { kind: "skip", reason: "file changed or edit is ambiguous; cannot safely invert" };
      }
      state = { kind: "text", text: inverted, mode, canonicalParent: rec.canonicalParent };
    }

    if (state.kind === "absent") return { kind: "remove", canonicalParent: state.canonicalParent };
    if (state.kind === "text") {
      return { kind: "write", canonicalParent: state.canonicalParent, content: Buffer.from(state.text, "utf8"), mode: state.mode };
    }
    if (state.kind === "buffer") {
      return { kind: "write", canonicalParent: state.canonicalParent, content: state.content, mode: state.mode };
    }
    if (state.kind === "symlink") {
      return { kind: "symlink", canonicalParent: state.canonicalParent, target: state.target };
    }
    return { kind: "skip", reason: "no recoverable outside-repo state" };
  }

  /** Frees all retained snapshots and blob buffers. */
  clear(): void {
    this.#snapshots.clear();
    this.#blobs.clear();
  }

  #evictOldTurns(): void {
    const keys = [...this.#snapshots.keys()].sort((a, b) => a - b);
    while (keys.length > this.#limits.maxTurnsRetained) {
      const oldest = keys.shift()!;
      this.#snapshots.delete(oldest);
    }
    // Enforce session-wide metadata entry budget, always keeping at least the newest turn.
    let totalEntries = this.retainedEntryCount;
    while (keys.length > 1 && totalEntries > this.#limits.maxSessionEntries) {
      const oldest = keys.shift()!;
      const removed = this.#snapshots.get(oldest);
      this.#snapshots.delete(oldest);
      if (removed) totalEntries -= snapshotEntryCount(removed);
    }
  }

  #gcBlobs(): void {
    const referenced = new Set<string>();
    for (const snap of this.#snapshots.values()) {
      for (const entry of snap.entries.values()) {
        if (entry.kind === "file") referenced.add(entry.blobHash);
      }
      for (const rec of snap.outsideEdits) {
        if (rec.kind === "pre_snapshot" && rec.entry.kind === "file") referenced.add(rec.entry.blobHash);
      }
      for (const rec of snap.ignoredInsideEdits) {
        if (rec.kind === "pre_snapshot" && rec.entry.kind === "file") referenced.add(rec.entry.blobHash);
      }
      for (const staged of snap.stagedPreSnapshots.values()) {
        if (staged.entry.kind === "file") referenced.add(staged.entry.blobHash);
      }
    }
    this.#blobs.retainOnly(referenced);
  }
}

function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? "" : "s"}`;
}

function formatRollbackSummary(input: {
  readonly restored: number;
  readonly removed: number;
  readonly recreated: number;
  readonly outsideRestored: number;
  readonly outsideRemoved: number;
  readonly untouchedOutsideCount: number;
  readonly skipped: ReadonlyArray<string>;
  readonly errors: ReadonlyArray<string>;
  readonly headMoved: boolean;
}): string {
  const parts: Array<string> = [];
  const totalWorkspace = input.restored + input.removed + input.recreated;
  const totalOutside = input.outsideRestored + input.outsideRemoved;
  const totalAll = totalWorkspace + totalOutside;

  if (input.errors.length > 0) {
    const preview = input.errors.slice(0, 2).join("; ");
    const more = input.errors.length > 2 ? ` (+${input.errors.length - 2} more)` : "";
    parts.push(`Warning: conversation rewound, but ${plural(input.errors.length, "file")} failed to roll back (${preview}${more})`);
  } else if (input.skipped.length > 0) {
    const preview = input.skipped.slice(0, 2).join(", ");
    const more = input.skipped.length > 2 ? ` (+${input.skipped.length - 2} more)` : "";
    parts.push(`Warning: incomplete file rollback — skipped ${plural(input.skipped.length, "file")}: ${preview}${more}`);
  }

  if (totalAll > 0) {
    const details: Array<string> = [];
    if (input.restored > 0) details.push(`${input.restored} modified`);
    if (input.recreated > 0) details.push(`${input.recreated} recreated`);
    if (input.removed > 0) details.push(`${input.removed} removed`);
    if (totalOutside > 0) details.push(`${totalOutside} outside repo`);
    parts.push(`Rolled back ${plural(totalAll, "file")} (${details.join(", ")})`);
  } else if (input.errors.length === 0 && input.skipped.length === 0) {
    parts.push("No file changes to roll back");
  }

  if (input.untouchedOutsideCount > 0) {
    parts.push(
      `${plural(input.untouchedOutsideCount, "outside-repo file")} left untouched (outside-repo rollback is off)`,
    );
  }
  if (input.errors.length > 0 && input.skipped.length > 0) {
    const preview = input.skipped.slice(0, 2).join(", ");
    const more = input.skipped.length > 2 ? ` (+${input.skipped.length - 2} more)` : "";
    parts.push(`Skipped ${plural(input.skipped.length, "file")}: ${preview}${more}`);
  }
  if (input.headMoved) {
    parts.push("git HEAD moved during rolled-back turns; working tree files were restored without git reset");
  }
  return parts.join(". ");
}
