// How often each skill was used, counted from the logs that the harnesses keep on this machine.
import { spawn } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { readJsonSafe, writeFileAtomic } from "./atomicFile.ts";

export interface SkillUsageSummary {
  readonly calls: number;
  readonly sessions: number;
  readonly lastUsed: string | null;
  readonly byHarness: Readonly<Record<string, number>>;
}

export interface UsageCacheMeta {
  readonly cachedFiles: number;
  readonly scannedFiles: number;
  readonly skippedFiles: number;
  readonly bytesRead: number;
  readonly scanMs: number;
  readonly updatedAt: string | null;
  readonly scanning: boolean;
}

interface LogRootSpec {
  readonly harness: "codex" | "claude" | "agy-cli" | "eixo-agy";
  readonly dir: string;
  readonly mode: "jsonl-recursive" | "agy-brain";
}

export interface SkillUsageOptions {
  readonly homeDir?: string;
  readonly dataDir?: string;
  readonly cacheDir?: string;
  readonly logRoots?: ReadonlyArray<LogRootSpec>;
}

interface CachedFileRecord {
  size: number;
  mtimeMs: number;
  inode: number;
  byteOffset: number;
  harness: "codex" | "claude" | "agy-cli" | "eixo-agy";
  skills: Record<string, { calls: number; lastTs: string }>;
}

interface SkillUsageCacheFile {
  version: 1;
  updatedAt: string;
  files: Record<string, CachedFileRecord>;
}

const SKILL_PATH_RE = /\/skills\/(?:default\/|[^/"'\s]+\/)?([A-Za-z0-9._-]+)\/SKILL\.md/gu;
const CODEX_SKILL_TAG_RE = /<skill>\s*<name>([^<]+)<\/name>/gu;
const RG_THRESHOLD_BYTES = 15 * 1024 * 1024;

function normalizeSkillName(raw: string): string {
  const cleaned = raw.trim().replace(/^\/+/u, "");
  if (!cleaned) return "";
  return cleaned.includes(":") ? cleaned.split(":").pop() ?? cleaned : cleaned;
}

function bumpSkill(
  map: Record<string, { calls: number; lastTs: string }>,
  skillName: string,
  ts: string,
): void {
  const n = normalizeSkillName(skillName);
  if (!n || n.length > 96) return;
  const cur = map[n];
  const nts = ts ? ts.slice(0, 24) : "";
  if (!cur) {
    map[n] = { calls: 1, lastTs: nts };
  } else {
    cur.calls += 1;
    if (nts && nts > cur.lastTs) cur.lastTs = nts;
  }
}

function extractSkillsFromLogLine(
  harness: "codex" | "claude" | "agy-cli" | "eixo-agy",
  line: string,
  out: Record<string, { calls: number; lastTs: string }>,
): void {
  if (!line || line.length < 10) return;

  if (harness === "codex") {
    if (!line.includes("<skill>") && !line.includes("SKILL.md")) return;
    if (line.includes('"role":"developer"') || line.includes('"type":"session_meta"')) return;
    try {
      const obj = JSON.parse(line) as {
        timestamp?: string;
        payload?: {
          type?: string;
          role?: string;
          content?: Array<{ text?: string }>;
          arguments?: unknown;
          input?: unknown;
        };
      };
      const ts = obj.timestamp ?? "";
      const pl = obj.payload;
      if (!pl) return;
      if (pl.type === "message" && pl.role === "user" && Array.isArray(pl.content)) {
        for (const c of pl.content) {
          const txt = typeof c?.text === "string" ? c.text : "";
          if (!txt.includes("<skill>")) continue;
          CODEX_SKILL_TAG_RE.lastIndex = 0;
          let m: RegExpExecArray | null;
          while ((m = CODEX_SKILL_TAG_RE.exec(txt)) !== null) {
            if (m[1]) bumpSkill(out, m[1], ts);
          }
        }
      } else if (pl.type === "function_call" || pl.type === "custom_tool_call") {
        const args = typeof pl.arguments === "string" ? pl.arguments : typeof pl.input === "string" ? pl.input : JSON.stringify(pl.arguments ?? pl.input ?? "");
        if (!args.includes("SKILL.md")) return;
        const seen = new Set<string>();
        SKILL_PATH_RE.lastIndex = 0;
        let m: RegExpExecArray | null;
        while ((m = SKILL_PATH_RE.exec(args)) !== null) {
          if (m[1] && !seen.has(m[1])) {
            seen.add(m[1]);
            bumpSkill(out, m[1], ts);
          }
        }
      }
    } catch {}
    return;
  }

  if (harness === "claude") {
    if (!line.includes('"type":"tool_use"')) return;
    if (!line.includes('"name":"Skill"') && !line.includes("SKILL.md")) return;
    try {
      const obj = JSON.parse(line) as {
        timestamp?: string;
        message?: {
          content?: Array<{ type?: string; name?: string; input?: Record<string, unknown> }>;
        };
      };
      const ts = obj.timestamp ?? "";
      const content = obj.message?.content;
      if (!Array.isArray(content)) return;
      for (const blk of content) {
        if (blk?.type !== "tool_use") continue;
        if (blk.name === "Skill") {
          const sk = blk.input?.skill ?? blk.input?.name;
          if (typeof sk === "string" && sk) bumpSkill(out, sk, ts);
        } else if (blk.input) {
          const inpStr = JSON.stringify(blk.input);
          if (!inpStr.includes("SKILL.md")) continue;
          const seen = new Set<string>();
          SKILL_PATH_RE.lastIndex = 0;
          let m: RegExpExecArray | null;
          while ((m = SKILL_PATH_RE.exec(inpStr)) !== null) {
            if (m[1] && !seen.has(m[1])) {
              seen.add(m[1]);
              bumpSkill(out, m[1], ts);
            }
          }
        }
      }
    } catch {}
    return;
  }

  // agy-cli / eixo-agy transcript.jsonl
  if (!line.includes('"tool_calls"') || !line.includes("SKILL.md")) return;
  try {
    const obj = JSON.parse(line) as {
      created_at?: string;
      tool_calls?: Array<{ name?: string; args?: Record<string, unknown> }>;
    };
    const ts = obj.created_at ?? "";
    if (!Array.isArray(obj.tool_calls)) return;
    for (const tc of obj.tool_calls) {
      if (!tc?.args) continue;
      const argsStr = JSON.stringify(tc.args);
      if (!argsStr.includes("SKILL.md")) continue;
      const seen = new Set<string>();
      SKILL_PATH_RE.lastIndex = 0;
      let m: RegExpExecArray | null;
      while ((m = SKILL_PATH_RE.exec(argsStr)) !== null) {
        if (m[1] && !seen.has(m[1])) {
          seen.add(m[1]);
          bumpSkill(out, m[1], ts);
        }
      }
    }
  } catch {}
}

async function walkLogFiles(root: LogRootSpec): Promise<Array<{ path: string; size: number; mtimeMs: number; inode: number }>> {
  const out: Array<{ path: string; size: number; mtimeMs: number; inode: number }> = [];
  if (!NodeFS.existsSync(root.dir)) return out;

  if (root.mode === "agy-brain") {
    let entries: Array<NodeFS.Dirent>;
    try {
      entries = await NodeFS.promises.readdir(root.dir, { withFileTypes: true });
    } catch {
      return out;
    }
    for (const ent of entries) {
      if (!ent.isDirectory()) continue;
      const tp = NodePath.join(root.dir, ent.name, ".system_generated", "logs", "transcript.jsonl");
      try {
        const st = await NodeFS.promises.stat(tp);
        if (st.isFile()) {
          out.push({ path: tp, size: st.size, mtimeMs: st.mtimeMs, inode: st.ino });
        }
      } catch {}
    }
    return out;
  }

  const stack = [root.dir];
  while (stack.length > 0) {
    const cur = stack.pop()!;
    let entries: Array<NodeFS.Dirent>;
    try {
      entries = await NodeFS.promises.readdir(cur, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const ent of entries) {
      const full = NodePath.join(cur, ent.name);
      if (ent.isDirectory()) {
        if (!ent.name.startsWith(".")) stack.push(full);
      } else if (ent.isFile() && ent.name.endsWith(".jsonl")) {
        try {
          const st = await NodeFS.promises.stat(full);
          out.push({ path: full, size: st.size, mtimeMs: st.mtimeMs, inode: st.ino });
        } catch {}
      }
    }
  }
  return out;
}

async function scanFileRangeNode(
  filePath: string,
  harness: "codex" | "claude" | "agy-cli" | "eixo-agy",
  startOffset: number,
  fileSize: number,
  outSkills: Record<string, { calls: number; lastTs: string }>,
): Promise<{ nextOffset: number; bytesRead: number }> {
  if (fileSize <= startOffset) {
    return { nextOffset: startOffset, bytesRead: 0 };
  }
  // Harnesses rotate their own logs; one that vanished must not end the whole scan.
  const fh = await NodeFS.promises.open(filePath, "r").catch(() => null);
  if (!fh) return { nextOffset: startOffset, bytesRead: 0 };
  const chunkSize = 256 * 1024;
  const buf = Buffer.allocUnsafe(chunkSize);
  let pos = startOffset;
  let totalRead = 0;
  let carryBuf: Buffer = Buffer.alloc(0);
  let committedOffset = startOffset;

  try {
    while (pos < fileSize) {
      const toRead = Math.min(chunkSize, fileSize - pos);
      const { bytesRead } = await fh.read(buf, 0, toRead, pos);
      if (bytesRead <= 0) break;
      pos += bytesRead;
      totalRead += bytesRead;
      const combined =
        carryBuf.length > 0
          ? Buffer.concat([carryBuf, buf.subarray(0, bytesRead)])
          : buf.subarray(0, bytesRead);
      const lastNl = combined.lastIndexOf(0x0a);
      if (lastNl === -1) {
        carryBuf = Buffer.from(combined);
        continue;
      }
      const complete = combined.subarray(0, lastNl).toString("utf8");
      carryBuf = Buffer.from(combined.subarray(lastNl + 1));
      committedOffset = pos - carryBuf.length;
      for (const line of complete.split("\n")) {
        extractSkillsFromLogLine(harness, line, outSkills);
      }
    }
    // Parse trailing line without newline if at EOF and looks like complete JSON
    if (carryBuf.length > 0) {
      const tail = carryBuf.toString("utf8");
      if (tail.trim().endsWith("}")) {
        extractSkillsFromLogLine(harness, tail, outSkills);
        committedOffset = pos;
      }
    }
  } finally {
    await fh.close().catch(() => {});
  }
  return { nextOffset: committedOffset, bytesRead: totalRead };
}

async function scanRootViaLocalRg(
  root: LogRootSpec,
  freshFileMap: ReadonlyMap<string, { size: number; mtimeMs: number; inode: number }>,
  cacheFiles: Record<string, CachedFileRecord>,
): Promise<boolean> {
  const pattern =
    root.harness === "codex"
      ? "<skill>|SKILL\\.md"
      : root.harness === "claude"
        ? '"name":"Skill"|SKILL\\.md'
        : "SKILL\\.md";

  // Without `--no-ignore`, a dotfiles repository that ignores the logs would hide them.
  const args = ["--no-config", "--no-ignore", "-N", "--with-filename", "--no-heading", "--color=never"];
  if (root.mode === "agy-brain") {
    args.push("--hidden", "-g", "transcript.jsonl");
  } else {
    args.push("-g", "*.jsonl");
  }
  args.push(pattern, root.dir);

  return new Promise<boolean>((resolve) => {
    const child = spawn("rg", args, { stdio: ["ignore", "pipe", "ignore"] });
    const perFile: Record<string, Record<string, { calls: number; lastTs: string }>> = {};
    let carryBuf: Buffer = Buffer.alloc(0);
    let errored = false;

    child.on("error", () => {
      errored = true;
      resolve(false);
    });

    child.stdout.on("data", (chunk: Buffer) => {
      const combined = carryBuf.length > 0 ? Buffer.concat([carryBuf, chunk]) : chunk;
      const lastNl = combined.lastIndexOf(0x0a);
      if (lastNl === -1) {
        carryBuf = Buffer.from(combined);
        return;
      }
      const complete = combined.subarray(0, lastNl).toString("utf8");
      carryBuf = Buffer.from(combined.subarray(lastNl + 1));
      for (const line of complete.split("\n")) {
        const sep = line.indexOf(":");
        if (sep <= 0) continue;
        const fpath = line.slice(0, sep);
        if (!freshFileMap.has(fpath)) continue;
        const raw = line.slice(sep + 1);
        let bucket = perFile[fpath];
        if (!bucket) {
          bucket = {};
          perFile[fpath] = bucket;
        }
        extractSkillsFromLogLine(root.harness, raw, bucket);
      }
    });

    child.on("close", (code) => {
      if (errored) return;
      if (carryBuf.length > 0) {
        const carry = carryBuf.toString("utf8");
        const sep = carry.indexOf(":");
        if (sep > 0) {
          const fpath = carry.slice(0, sep);
          if (freshFileMap.has(fpath)) {
            let bucket = perFile[fpath];
            if (!bucket) {
              bucket = {};
              perFile[fpath] = bucket;
            }
            extractSkillsFromLogLine(root.harness, carry.slice(sep + 1), bucket);
          }
        }
      }
      // rg returns 0 (matches found) or 1 (no matches found); >1 indicates error
      if (code !== 0 && code !== 1) {
        resolve(false);
        return;
      }
      for (const [fpath, meta] of freshFileMap.entries()) {
        cacheFiles[fpath] = {
          size: meta.size,
          mtimeMs: meta.mtimeMs,
          inode: meta.inode,
          byteOffset: meta.size,
          harness: root.harness,
          skills: perFile[fpath] ?? {},
        };
      }
      resolve(true);
    });
  });
}

export class SkillUsageCache {
  readonly #cacheFilePath: string;
  readonly #homeDir: string;
  readonly #dataDir: string;
  readonly #explicitRoots: ReadonlyArray<LogRootSpec> | undefined;
  #cache: SkillUsageCacheFile | null = null;
  #inflight: Promise<UsageCacheMeta> | null = null;
  #lastMeta: UsageCacheMeta = {
    cachedFiles: 0,
    scannedFiles: 0,
    skippedFiles: 0,
    bytesRead: 0,
    scanMs: 0,
    updatedAt: null,
    scanning: false,
  };
  #liveBumps = new Map<string, { calls: number; lastTs: string; byHarness: Record<string, number> }>();

  constructor(options: SkillUsageOptions) {
    this.#homeDir = options.homeDir ?? NodeOS.homedir();
    this.#dataDir = options.dataDir ?? NodePath.join(this.#homeDir, ".local", "share", "eixo");
    const cacheDir = options.cacheDir ?? NodePath.join(this.#homeDir, ".cache", "eixo");
    this.#cacheFilePath = NodePath.join(cacheDir, "skill-usage-cache.json");
    this.#explicitRoots = options.logRoots;
    this.#loadFromDisk();
  }

  #resolveLogRoots(): ReadonlyArray<LogRootSpec> {
    if (this.#explicitRoots) return this.#explicitRoots;
    const roots: Array<LogRootSpec> = [
      { harness: "codex", dir: NodePath.join(this.#homeDir, ".codex", "sessions"), mode: "jsonl-recursive" },
      { harness: "claude", dir: NodePath.join(this.#homeDir, ".claude", "projects"), mode: "jsonl-recursive" },
      { harness: "agy-cli", dir: NodePath.join(this.#homeDir, ".gemini", "antigravity-cli", "brain"), mode: "agy-brain" },
    ];
    const agyProvidersRoot = NodePath.join(this.#dataDir, "runtime", "userdata", "providers", "antigravity");
    if (NodeFS.existsSync(agyProvidersRoot)) {
      try {
        for (const ent of NodeFS.readdirSync(agyProvidersRoot, { withFileTypes: true })) {
          if (!ent.isDirectory()) continue;
          const brain = NodePath.join(agyProvidersRoot, ent.name, "antigravity-acp", "brain");
          if (NodeFS.existsSync(brain)) {
            roots.push({ harness: "eixo-agy", dir: brain, mode: "agy-brain" });
          }
        }
      } catch {}
    }
    return roots;
  }

  #loadFromDisk(): void {
    const parsed = readJsonSafe<SkillUsageCacheFile>(this.#cacheFilePath);
    if (parsed && parsed.version === 1 && parsed.files && typeof parsed.files === "object") {
      this.#cache = parsed;
      const count = Object.keys(parsed.files).length;
      this.#lastMeta = {
        cachedFiles: count,
        scannedFiles: 0,
        skippedFiles: count,
        bytesRead: 0,
        scanMs: 0,
        updatedAt: parsed.updatedAt ?? null,
        scanning: false,
      };
    }
  }

  #saveToDisk(): void {
    if (!this.#cache) return;
    const dir = NodePath.dirname(this.#cacheFilePath);
    NodeFS.mkdirSync(dir, { recursive: true, mode: 0o700 });
    writeFileAtomic(this.#cacheFilePath, JSON.stringify(this.#cache), 0o600);
  }

  hasWarmCache(): boolean {
    return this.#cache !== null && Object.keys(this.#cache.files).length > 0;
  }

  get meta(): UsageCacheMeta {
    return {
      ...this.#lastMeta,
      scanning: this.#inflight !== null,
    };
  }

  recordLiveUse(skillName: string, harness: string): void {
    const n = normalizeSkillName(skillName);
    if (!n) return;
    const ts = new Date().toISOString();
    const cur = this.#liveBumps.get(n);
    if (!cur) {
      this.#liveBumps.set(n, { calls: 1, lastTs: ts, byHarness: { [harness]: 1 } });
    } else {
      cur.calls += 1;
      cur.lastTs = ts;
      cur.byHarness[harness] = (cur.byHarness[harness] ?? 0) + 1;
    }
  }

  getTotals(): Map<string, SkillUsageSummary> {
    const agg = new Map<string, { calls: number; sessions: number; lastUsed: string | null; byHarness: Record<string, number> }>();
    const files = this.#cache?.files ?? {};
    for (const rec of Object.values(files)) {
      for (const [skill, st] of Object.entries(rec.skills)) {
        if (!st || st.calls <= 0) continue;
        let a = agg.get(skill);
        if (!a) {
          a = { calls: 0, sessions: 0, lastUsed: null, byHarness: {} };
          agg.set(skill, a);
        }
        a.calls += st.calls;
        a.sessions += 1;
        a.byHarness[rec.harness] = (a.byHarness[rec.harness] ?? 0) + st.calls;
        if (st.lastTs && (!a.lastUsed || st.lastTs > a.lastUsed)) {
          a.lastUsed = st.lastTs;
        }
      }
    }
    for (const [skill, bump] of this.#liveBumps.entries()) {
      let a = agg.get(skill);
      if (!a) {
        a = { calls: 0, sessions: 0, lastUsed: null, byHarness: {} };
        agg.set(skill, a);
      }
      a.calls += bump.calls;
      a.sessions = Math.max(a.sessions, 1);
      for (const [h, cnt] of Object.entries(bump.byHarness)) {
        a.byHarness[h] = (a.byHarness[h] ?? 0) + cnt;
      }
      if (!a.lastUsed || bump.lastTs > a.lastUsed) {
        a.lastUsed = bump.lastTs;
      }
    }
    return agg;
  }

  /**
   * 100% local incremental scan:
   * - Unchanged files (same inode, size, mtimeMs): skipped with 0 reads.
   * - Appended files (same inode, grew): reads ONLY bytes from previous byteOffset.
   * - New/replaced files: scanned via local rg (for large cold sets) or Node chunked reader.
   */
  refreshIncremental(): Promise<UsageCacheMeta> {
    if (this.#inflight) return this.#inflight;
    const task = this.#refreshInternal().finally(() => {
      if (this.#inflight === task) {
        this.#inflight = null;
      }
    });
    this.#inflight = task;
    return task;
  }

  async #refreshInternal(): Promise<UsageCacheMeta> {
    const t0 = Date.now();
    if (!this.#cache) {
      this.#cache = { version: 1, updatedAt: new Date().toISOString(), files: {} };
    }
    const files = this.#cache.files;
    const roots = this.#resolveLogRoots();
    const seenPaths = new Set<string>();

    let scannedFiles = 0;
    let skippedFiles = 0;
    let bytesRead = 0;
    let dirty = false;
    const scannedHarnesses = new Set<string>();
    const markScannedHarness = (harness: LogRootSpec["harness"]) => {
      scannedHarnesses.add(harness);
      if (harness === "eixo-agy" || harness === "agy-cli") {
        scannedHarnesses.add("antigravity");
      }
    };

    for (const root of roots) {
      const discovered = await walkLogFiles(root);
      const freshForRoot = new Map<string, { size: number; mtimeMs: number; inode: number }>();
      let freshBytesForRoot = 0;

      for (const f of discovered) {
        seenPaths.add(f.path);
        const prev = files[f.path];
        if (prev && prev.size === f.size && prev.mtimeMs === f.mtimeMs && prev.inode === f.inode) {
          skippedFiles += 1;
          continue;
        }
        if (prev && prev.inode === f.inode && f.size > prev.byteOffset) {
          // Incremental tail read from byteOffset only!
          const res = await scanFileRangeNode(f.path, root.harness, prev.byteOffset, f.size, prev.skills);
          prev.size = f.size;
          prev.mtimeMs = f.mtimeMs;
          prev.byteOffset = res.nextOffset;
          scannedFiles += 1;
          bytesRead += res.bytesRead;
          markScannedHarness(root.harness);
          dirty = true;
          continue;
        }
        freshForRoot.set(f.path, { size: f.size, mtimeMs: f.mtimeMs, inode: f.inode });
        freshBytesForRoot += f.size;
      }

      if (freshForRoot.size > 0) {
        let usedRg = false;
        if (freshBytesForRoot >= RG_THRESHOLD_BYTES) {
          usedRg = await scanRootViaLocalRg(root, freshForRoot, files);
        }
        if (usedRg) {
          scannedFiles += freshForRoot.size;
          bytesRead += freshBytesForRoot;
          markScannedHarness(root.harness);
          dirty = true;
        } else {
          for (const [fpath, meta] of freshForRoot.entries()) {
            const skillsMap: Record<string, { calls: number; lastTs: string }> = {};
            const res = await scanFileRangeNode(fpath, root.harness, 0, meta.size, skillsMap);
            files[fpath] = {
              size: meta.size,
              mtimeMs: meta.mtimeMs,
              inode: meta.inode,
              byteOffset: res.nextOffset,
              harness: root.harness,
              skills: skillsMap,
            };
            scannedFiles += 1;
            bytesRead += res.bytesRead;
            markScannedHarness(root.harness);
            dirty = true;
          }
        }
      }
    }

    // Prune deleted log files
    for (const cachedPath of Object.keys(files)) {
      if (!seenPaths.has(cachedPath)) {
        delete files[cachedPath];
        dirty = true;
      }
    }

    const nowIso = new Date().toISOString();
    if (dirty) {
      this.#cache.updatedAt = nowIso;
      // Clear live bumps only for harnesses whose logs were scanned in this refresh (preserve e.g. Cursor live bumps).
      for (const [skill, bump] of this.#liveBumps.entries()) {
        for (const h of Object.keys(bump.byHarness)) {
          if (scannedHarnesses.has(h)) {
            bump.calls -= bump.byHarness[h] ?? 0;
            delete bump.byHarness[h];
          }
        }
        if (bump.calls <= 0 || Object.keys(bump.byHarness).length === 0) {
          this.#liveBumps.delete(skill);
        }
      }
      try {
        this.#saveToDisk();
      } catch {}
    }

    this.#lastMeta = {
      cachedFiles: Object.keys(files).length,
      scannedFiles,
      skippedFiles,
      bytesRead,
      scanMs: Date.now() - t0,
      updatedAt: this.#cache.updatedAt || nowIso,
      scanning: false,
    };
    return this.#lastMeta;
  }
}
