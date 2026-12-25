import { execFile } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { promisify } from "node:util";

import { readJsonSafe, writeFileAtomic } from "./atomicFile.ts";
import { type SkillUsageOptions, type SkillUsageSummary } from "./skillUsage.ts";

const execFileAsync = promisify(execFile);

export type SkillScope = "local" | "global" | "system" | "builtin";

export type SkillUpdateKind =
  | "skills-cli"
  | "skills-add"
  | "claude-plugin"
  | "git"
  | "clawhub"
  | "system"
  | "none";

export type SkillUpdateStatus = "unknown" | "up_to_date" | "outdated" | "modified" | "error";

export interface SkillLocation {
  readonly harness: string;
  readonly scope: SkillScope;
  readonly entryPath: string;
  readonly realPath: string;
  readonly isSymlink: boolean;
}

export interface SkillActionStep {
  readonly op: "remove_dir" | "unlink" | "move" | "symlink" | "plugin_uninstall";
  readonly from: string;
  readonly to?: string;
  readonly note?: string;
}

export interface SkillUpdateCheckResult {
  readonly updateAvailable: boolean;
  readonly latestVersion: string | null;
  readonly updateStatus: SkillUpdateStatus;
  readonly updateMessage: string | null;
  readonly checkedAt: string;
}

export interface ManagedSkillRecord {
  readonly id: string;
  readonly name: string;
  readonly description: string;
  readonly path: string;
  readonly dirPath: string;
  readonly source: string;
  readonly origin: string;
  readonly scope: SkillScope;
  readonly harnessScope: string | null;
  readonly harnessManaged: boolean;
  readonly isExternalTarget: boolean;
  readonly locations: ReadonlyArray<SkillLocation>;
  readonly linkedHarnesses: ReadonlyArray<string>;
  readonly duplicatePaths: ReadonlyArray<string>;
  /** The duplicate folders do not all have the same contents, so merging them would lose data. */
  readonly copiesDiffer: boolean;
  readonly canDelete: boolean;
  readonly deleteLabel: string;
  readonly deletePlan: ReadonlyArray<SkillActionStep>;
  readonly canDedup: boolean;
  readonly dedupTarget: string | null;
  readonly dedupReason: string | null;
  readonly dedupPlan: ReadonlyArray<SkillActionStep>;
  readonly usageCount: number;
  readonly usageSessions: number;
  readonly lastUsed: string | null;
  readonly usageByHarness: Readonly<Record<string, number>>;
  readonly version: string | null;
  readonly updateKind: SkillUpdateKind;
  readonly remoteSource: string | null;
  readonly pluginId: string | null;
  readonly gitRepoRoot: string | null;
  readonly updateAvailable: boolean;
  readonly latestVersion: string | null;
  readonly updateStatus: SkillUpdateStatus;
  readonly updateMessage: string | null;
}

/** The skill that comes with eixo and explains how to customize it. */
export const CUSTOMIZE_SKILL = "customize-eixo";

export interface SkillManagerOptions extends SkillUsageOptions {
  /** Skills that come with eixo. They are only listed: the user's own of the same name win. */
  readonly skillsDir?: string;
}

interface ParsedFrontmatter {
  readonly name: string;
  readonly description: string;
  readonly version: string | null;
  readonly source: string | null;
  readonly declaredHarnesses: ReadonlyArray<string>;
  readonly claudeOnlyHints: boolean;
}

interface LockSkillEntry {
  readonly source?: string;
  readonly sourceUrl?: string;
  readonly sourceType?: string;
  readonly skillPath?: string;
  readonly skillFolderHash?: string;
  readonly computedHash?: string;
  readonly updatedAt?: string;
}

interface ClaudePluginEntry {
  readonly pluginId: string;
  readonly installPath: string;
  readonly version: string | null;
  readonly gitCommitSha: string | null;
  readonly repoUrl: string | null;
  readonly marketplaceDir: string | null;
}

const FRONTMATTER_READ_BYTES = 4096;
const GITHUB_REPO_RE = /https?:\/\/github\.com\/([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)/u;
const OWNER_REPO_RE = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/u;

function homeDirOf(opts?: SkillManagerOptions): string {
  return opts?.homeDir ?? NodeOS.homedir();
}

function tildePath(p: string, homeDir: string): string {
  if (!p) return "";
  if (p === homeDir) return "~";
  if (p.startsWith(`${homeDir}/`)) return `~${p.slice(homeDir.length)}`;
  return p;
}

function isPathInside(child: string, parent: string): boolean {
  const rel = NodePath.relative(parent, child);
  return rel !== "" && !rel.startsWith("..") && !NodePath.isAbsolute(rel);
}

function normalizeGitHubSource(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim().replace(/\.git$/u, "");
  if (OWNER_REPO_RE.test(trimmed)) return trimmed;
  const m = GITHUB_REPO_RE.exec(trimmed);
  if (m?.[1]) return m[1].replace(/\.git$/u, "");
  return null;
}

function normalizeHarnessToken(raw: string): string | null {
  const s = raw.trim().toLowerCase().replace(/^["']|["']$/gu, "");
  if (!s) return null;
  if (s === "claude" || s === "claude-code" || s === "claudeagent" || s === "claude_code") return "claude";
  if (s === "codex" || s === "openai-codex") return "codex";
  if (s === "agy" || s === "antigravity" || s === "antigravity-cli") return "antigravity";
  if (s === "gemini" || s === "gemini-cli") return "gemini";
  if (s === "cursor" || s === "grok") return "cursor";
  if (s === "opencode") return "opencode";
  if (s === "pi") return "pi";
  if (s === "hermes") return "hermes";
  return null;
}

function parseHarnessListValue(raw: string): Array<string> {
  const cleaned = raw.trim().replace(/^\[|\]$/gu, "");
  if (!cleaned) return [];
  const out: Array<string> = [];
  for (const tok of cleaned.split(/[,\s]+/u)) {
    const norm = normalizeHarnessToken(tok);
    if (norm && !out.includes(norm)) out.push(norm);
  }
  return out;
}

export function parseSkillFrontmatterRich(raw: string, fallbackName: string): ParsedFrontmatter {
  const match = /^---\r?\n([\s\S]*?)(?:\r?\n---(?:\r?\n|$)|\s*$)/u.exec(raw.replace(/^\uFEFF/u, ""));
  if (!match?.[1]) {
    return { name: fallbackName, description: "", version: null, source: null, declaredHarnesses: [], claudeOnlyHints: false };
  }
  const lines = match[1].split(/\r?\n/u);
  let name = fallbackName;
  let version: string | null = null;
  let source: string | null = null;
  const declaredHarnesses: Array<string> = [];
  let claudeOnlyHints = false;
  let inMetadata = false;
  let collectingDesc = false;
  const descParts: Array<string> = [];

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i] ?? "";
    if (collectingDesc) {
      if (/^[ \t]+/u.test(line)) {
        const cleaned = line.trim();
        if (cleaned) descParts.push(cleaned);
        continue;
      }
      collectingDesc = false;
    }

    if (/^metadata:\s*$/u.test(line)) {
      inMetadata = true;
      continue;
    }
    if (inMetadata && !/^[ \t]+/u.test(line) && line.trim() !== "") {
      inMetadata = false;
    }

    const kv = inMetadata
      ? /^[ \t]+([A-Za-z0-9_-]+):\s*(.*?)\s*$/u.exec(line)
      : /^([A-Za-z0-9_-]+):\s*(.*?)\s*$/u.exec(line);
    if (!kv) continue;
    const key = (kv[1] ?? "").toLowerCase();
    const val = (kv[2] ?? "").replace(/^["']|["']$/gu, "").trim();

    if (!inMetadata && key === "name" && val) {
      name = val;
    } else if (!inMetadata && key === "description") {
      // The value may go on in the indented lines below.
      collectingDesc = true;
      descParts.splice(0, Infinity, ...(val === "" || /^[>|][+-]?$/u.test(val) ? [] : [kv[2] ?? ""]));
    } else if (key === "version" && val && !version) {
      version = val;
    } else if ((key === "source" || key === "repository" || key === "repo" || key === "homepage" || key === "url") && val && !source) {
      source = val;
    } else if ((key === "harness" || key === "harnesses" || key === "agents" || key === "compatibility") && val) {
      for (const h of parseHarnessListValue(val)) {
        if (!declaredHarnesses.includes(h)) declaredHarnesses.push(h);
      }
    } else if (
      !inMetadata &&
      (key === "allowed-tools" || (key === "context" && val.toLowerCase() === "fork") || key === "agent")
    ) {
      claudeOnlyHints = true;
    }
  }
  const description = descParts.join(" ").replace(/^(["'])(.*)\1$/su, "$2").trim().slice(0, 240);

  return {
    name: name || fallbackName,
    description,
    version,
    source,
    declaredHarnesses,
    claudeOnlyHints,
  };
}

function readSkillFrontmatterFile(skillMdPath: string, fallbackName: string): ParsedFrontmatter | null {
  let fd: number | null = null;
  try {
    const buf = Buffer.allocUnsafe(FRONTMATTER_READ_BYTES);
    fd = NodeFS.openSync(skillMdPath, "r");
    const n = NodeFS.readSync(fd, buf, 0, FRONTMATTER_READ_BYTES, 0);
    return parseSkillFrontmatterRich(buf.toString("utf8", 0, n), fallbackName);
  } catch {
    return null;
  } finally {
    if (fd !== null) {
      try {
        NodeFS.closeSync(fd);
      } catch {}
    }
  }
}

function loadSkillsLock(filePath: string): Record<string, LockSkillEntry> {
  const parsed = readJsonSafe<{ skills?: Record<string, LockSkillEntry> }>(filePath);
  if (!parsed || typeof parsed !== "object" || !parsed.skills || typeof parsed.skills !== "object") {
    return {};
  }
  return parsed.skills;
}

function loadClaudePlugins(homeDir: string): ReadonlyArray<ClaudePluginEntry> {
  const installedPath = NodePath.join(homeDir, ".claude", "plugins", "installed_plugins.json");
  const marketplacesPath = NodePath.join(homeDir, ".claude", "plugins", "known_marketplaces.json");
  const installed = readJsonSafe<{
    plugins?: Record<
      string,
      Array<{
        installPath?: string;
        version?: string;
        gitCommitSha?: string;
      }>
    >;
  }>(installedPath);
  if (!installed?.plugins) return [];

  const marketplaces =
    readJsonSafe<
      Record<
        string,
        {
          source?: { source?: string; repo?: string; url?: string };
          installLocation?: string;
        }
      >
    >(marketplacesPath) ?? {};

  const out: Array<ClaudePluginEntry> = [];
  for (const [pluginId, entries] of Object.entries(installed.plugins)) {
    const first = Array.isArray(entries) ? entries[0] : undefined;
    if (!first?.installPath) continue;
    const mpName = pluginId.includes("@") ? pluginId.split("@").pop() ?? "" : "";
    const mp = mpName ? marketplaces[mpName] : undefined;
    const repoUrl = mp?.source?.repo
      ? mp.source.repo
      : mp?.source?.url
        ? normalizeGitHubSource(mp.source.url) ?? mp.source.url
        : null;
    out.push({
      pluginId,
      installPath: first.installPath,
      version: first.version ?? null,
      gitCommitSha: first.gitCommitSha ?? null,
      repoUrl,
      marketplaceDir: mp?.installLocation ?? null,
    });
  }
  return out;
}

function findGitMetadata(dirPath: string, stopDirs: ReadonlySet<string>): {
  gitRepoRoot: string;
  shortSha: string | null;
  remoteUrl: string | null;
} | null {
  let cur = dirPath;
  for (let depth = 0; depth <= 3; depth += 1) {
    if (stopDirs.has(cur) || cur === "/" || cur === NodePath.dirname(cur)) break;
    const dotGit = NodePath.join(cur, ".git");
    if (NodeFS.existsSync(dotGit)) {
      let gitDir = dotGit;
      try {
        if (NodeFS.statSync(dotGit).isFile()) {
          const ptr = NodeFS.readFileSync(dotGit, "utf8").trim();
          const m = /^gitdir:\s*(.+)$/u.exec(ptr);
          if (m?.[1]) {
            gitDir = NodePath.resolve(cur, m[1].trim());
          }
        }
      } catch {
        return null;
      }
      let shortSha: string | null = null;
      try {
        const head = NodeFS.readFileSync(NodePath.join(gitDir, "HEAD"), "utf8").trim();
        if (head.startsWith("ref:")) {
          const refPath = head.slice(4).trim();
          const direct = NodePath.join(gitDir, refPath);
          if (NodeFS.existsSync(direct)) {
            shortSha = NodeFS.readFileSync(direct, "utf8").trim().slice(0, 7) || null;
          } else {
            const packed = NodePath.join(gitDir, "packed-refs");
            if (NodeFS.existsSync(packed)) {
              for (const line of NodeFS.readFileSync(packed, "utf8").split(/\r?\n/u)) {
                if (line.endsWith(` ${refPath}`)) {
                  shortSha = line.slice(0, 7);
                  break;
                }
              }
            }
          }
        } else if (/^[0-9a-f]{7,40}$/iu.test(head)) {
          shortSha = head.slice(0, 7);
        }
      } catch {}

      let remoteUrl: string | null = null;
      try {
        const cfg = NodeFS.readFileSync(NodePath.join(gitDir, "config"), "utf8");
        const m = /\[remote "origin"\][\s\S]*?\burl\s*=\s*([^\r\n]+)/u.exec(cfg);
        if (m?.[1]) {
          // The URL is shown, and it may have a token in it.
          remoteUrl = m[1].trim().replace(/^(https?:\/\/)[^/@]*@/u, "$1");
        }
      } catch {}

      return { gitRepoRoot: cur, shortSha, remoteUrl };
    }
    cur = NodePath.dirname(cur);
  }
  return null;
}

function readAdjacentVersion(dirPath: string, stopDirs: ReadonlySet<string>): string | null {
  for (const cand of [
    NodePath.join(dirPath, "VERSION"),
    NodePath.join(dirPath, "package.json"),
    NodePath.join(dirPath, "..", "..", "..", "VERSION"),
  ]) {
    const resolved = NodePath.resolve(cand);
    if (stopDirs.has(NodePath.dirname(resolved))) continue;
    try {
      if (!NodeFS.existsSync(resolved)) continue;
      if (resolved.endsWith("package.json")) {
        const pkg = readJsonSafe<{ version?: string }>(resolved);
        if (pkg?.version) return `v${pkg.version.replace(/^v/u, "")}`;
      } else {
        const txt = NodeFS.readFileSync(resolved, "utf8").trim();
        if (txt && txt.length <= 32) return txt.startsWith("v") ? txt : `v${txt}`;
      }
    } catch {}
  }
  return null;
}

function readClawHubOrigin(dirPath: string): { version: string | null; source: string | null } | null {
  for (const cand of [
    NodePath.join(dirPath, ".clawhub", "origin.json"),
    NodePath.join(dirPath, "clawhub.json"),
  ]) {
    const parsed = readJsonSafe<{ slug?: string; installedVersion?: string; version?: string; registry?: string }>(cand);
    if (parsed && (parsed.slug || parsed.registry)) {
      const v = parsed.installedVersion ?? parsed.version ?? null;
      return {
        version: v ? (v.startsWith("v") ? v : `v${v}`) : null,
        source: parsed.slug ? `clawhub:${parsed.slug}` : parsed.registry ?? "clawhub",
      };
    }
  }
  return null;
}

type SkillScopeGroup = "local" | "global";

interface SkillRoot {
  readonly harness: string;
  readonly dir: string;
  readonly scope: SkillScope;
}

/** The only list of skill folders. Scanning, classification, deletion and git lookup all derive from it. */
const PROJECT_SKILL_ROOTS: ReadonlyArray<readonly [harness: string, dir: string]> = [
  ["project:agents", ".agents/skills"],
  ["project:claude", ".claude/skills"],
  ["project:codex", ".codex/skills"],
  ["project:cursor", ".cursor/skills"],
  ["project:agent", ".agent/skills"],
  ["project:gemini", ".gemini/skills"],
];
const GLOBAL_SKILL_ROOTS: ReadonlyArray<readonly [harness: string, dir: string, scope?: SkillScope]> = [
  ["agents", ".agents/skills"],
  ["claude", ".claude/skills"],
  ["codex", ".codex/skills"],
  ["cursor", ".cursor/skills"],
  ["cursor-builtin", ".cursor/skills-cursor", "builtin"],
  ["antigravity", ".gemini/config/skills"],
  ["gemini", ".gemini/skills"],
  ["opencode", ".config/opencode/skills"],
  ["hermes", ".hermes/skills"],
  ["pi", ".pi/agent/skills"],
];

function buildScanRoots(cwd: string, homeDir: string): ReadonlyArray<SkillRoot> {
  const normCwd = realPathOrSelf(cwd);
  const normHome = realPathOrSelf(homeDir);
  const project: ReadonlyArray<SkillRoot> =
    normCwd === normHome
      ? []
      : PROJECT_SKILL_ROOTS.map(([harness, dir]) => ({ harness, dir: NodePath.join(normCwd, dir), scope: "local" }));
  const global = GLOBAL_SKILL_ROOTS.map(
    ([harness, dir, scope]): SkillRoot => ({ harness, dir: NodePath.join(normHome, dir), scope: scope ?? "global" }),
  );
  return [...project, ...global];
}

/** Skill roots and their parents up to home/project: git repos found there are not the skill's own. */
function skillSearchStopDirs(roots: ReadonlyArray<SkillRoot>, cwd: string, homeDir: string): ReadonlySet<string> {
  const stops = new Set<string>(["/", homeDir, cwd]);
  for (const root of roots) {
    for (let dir = root.dir; !stops.has(dir); dir = NodePath.dirname(dir)) stops.add(dir);
  }
  return stops;
}

function classifyOrigin(
  realPath: string,
  cwd: string,
  homeDir: string,
  fallbackHarness: string,
): { origin: string; scope: SkillScope; isExternalTarget: boolean } {
  if (realPath.startsWith("/usr/share/omarchy/")) {
    return { origin: "omarchy", scope: "system", isExternalTarget: true };
  }
  if (realPath.startsWith("/usr/") || realPath.startsWith("/opt/") || realPath.startsWith("/etc/")) {
    return { origin: "system", scope: "system", isExternalTarget: true };
  }
  const normCwd = realPathOrSelf(cwd);
  const normHome = realPathOrSelf(homeDir);
  if (isPathInside(realPath, NodePath.join(normHome, ".claude", "skills", "synced"))) {
    return { origin: "claude-synced", scope: "global", isExternalTarget: false };
  }
  if (isPathInside(realPath, NodePath.join(normHome, ".claude", "plugins", "cache"))) {
    return { origin: "claude-plugin", scope: "global", isExternalTarget: true };
  }
  const root = buildScanRoots(normCwd, normHome).find((r) => isPathInside(realPath, r.dir));
  if (root) {
    return { origin: root.harness, scope: root.scope, isExternalTarget: root.scope === "builtin" };
  }
  if (normCwd !== normHome && isPathInside(realPath, normCwd)) {
    return { origin: fallbackHarness.startsWith("project") ? fallbackHarness : "project", scope: "local", isExternalTarget: false };
  }
  // External app-owned skill (e.g. ~/.local/lib/hypr-computer/... or ~/.local/share/terminal-browser/...)
  const appMatch = /\/\.local\/(?:lib|share)\/([^/]+)\//u.exec(realPath);
  return {
    origin: appMatch?.[1] ? `app:${appMatch[1]}` : "external",
    scope: "global",
    isExternalTarget: true,
  };
}

/**
 * True only for a direct child of a skills root in the same scope. A project entry that links to a
 * global skill (or the reverse) must never delete or move the other scope's folder.
 */
function isSafeRemovableSkillDir(dirPath: string, scopeGroup: SkillScopeGroup, cwd: string, homeDir: string): boolean {
  const parent = NodePath.dirname(NodePath.resolve(dirPath));
  return buildScanRoots(cwd, homeDir).some((r) => r.scope === scopeGroup && r.dir === parent);
}

function realPathOrSelf(p: string): string {
  try {
    return NodeFS.realpathSync(p);
  } catch {
    return NodePath.resolve(p);
  }
}

const SKILL_COMPARE_MAX_FILES = 512;
const SKILL_COMPARE_MAX_BYTES = 8 * 1024 * 1024;
const SKILL_COMPARE_MAX_DEPTH = 12;

/** Byte-for-byte comparison of two skill folders. Anything unreadable, oversized, or unusual counts as different. */
function skillDirsIdentical(
  a: string,
  b: string,
  budget = { files: SKILL_COMPARE_MAX_FILES, bytes: SKILL_COMPARE_MAX_BYTES },
  depth = 0,
): boolean {
  if (depth > SKILL_COMPARE_MAX_DEPTH) return false;
  try {
    const entriesA = NodeFS.readdirSync(a, { withFileTypes: true });
    const namesB = new Set(NodeFS.readdirSync(b));
    if (entriesA.length !== namesB.size) return false;
    return entriesA.every((ent) => {
      if (!namesB.has(ent.name)) return false;
      budget.files -= 1;
      if (budget.files < 0) return false;
      const pa = NodePath.join(a, ent.name);
      const pb = NodePath.join(b, ent.name);
      const stB = NodeFS.lstatSync(pb);
      if (ent.isDirectory()) return stB.isDirectory() && skillDirsIdentical(pa, pb, budget, depth + 1);
      if (ent.isSymbolicLink()) return stB.isSymbolicLink() && NodeFS.readlinkSync(pa) === NodeFS.readlinkSync(pb);
      const stA = NodeFS.lstatSync(pa);
      if (!stA.isFile() || !stB.isFile() || stA.size !== stB.size) return false;
      if ((stA.mode & 0o111) !== (stB.mode & 0o111)) return false;
      budget.bytes -= stA.size;
      if (budget.bytes < 0) return false;
      return NodeFS.readFileSync(pa).equals(NodeFS.readFileSync(pb));
    });
  } catch {
    return false;
  }
}

function dirMtimeMs(dirPath: string): number {
  try {
    const sk = NodePath.join(dirPath, "SKILL.md");
    if (NodeFS.existsSync(sk)) return NodeFS.statSync(sk).mtimeMs;
    return NodeFS.statSync(dirPath).mtimeMs;
  } catch {
    return 0;
  }
}

function readBundledSkills(
  dir: string | undefined,
): ReadonlyArray<{ readonly name: string; readonly description: string; readonly path: string }> {
  if (!dir) return [];
  let names: Array<string>;
  try {
    names = NodeFS.readdirSync(dir);
  } catch {
    return [];
  }
  return names.flatMap((name) => {
    const path = NodePath.join(dir, name, "SKILL.md");
    const fm = readSkillFrontmatterFile(path, name);
    return fm ? [{ name: fm.name, description: fm.description, path }] : [];
  });
}

export function discoverManagedSkills(input: {
  readonly cwd: string;
  readonly activeHarness?: string | undefined;
  readonly providerSkills?: ReadonlyArray<{
    readonly name: string;
    readonly description?: string | null | undefined;
    readonly path?: string | null | undefined;
  }>;
  readonly usageTotals?: ReadonlyMap<string, SkillUsageSummary>;
  readonly updateChecks?: ReadonlyMap<string, SkillUpdateCheckResult> | undefined;
  readonly options?: SkillManagerOptions | undefined;
}): ReadonlyArray<ManagedSkillRecord> {
  const homeDir = homeDirOf(input.options);
  const normCwd = realPathOrSelf(input.cwd);
  const normHome = realPathOrSelf(homeDir);
  const roots = buildScanRoots(normCwd, normHome);
  const globalLock = loadSkillsLock(NodePath.join(normHome, ".agents", ".skill-lock.json"));
  const projectLock = normCwd !== normHome ? loadSkillsLock(NodePath.join(normCwd, "skills-lock.json")) : {};
  const claudePlugins = loadClaudePlugins(normHome);
  const stopDirs = skillSearchStopDirs(roots, normCwd, normHome);

  interface Bucket {
    name: string;
    scopeGroup: SkillScopeGroup;
    description: string;
    frontmatter: ParsedFrontmatter;
    locations: Array<SkillLocation>;
    pluginEntry?: ClaudePluginEntry;
  }

  const buckets = new Map<string, Bucket>();

  const pushOccurrence = (
    name: string,
    fm: ParsedFrontmatter,
    loc: SkillLocation,
    pluginEntry?: ClaudePluginEntry,
  ) => {
    const scopeGroup: SkillScopeGroup = loc.scope === "local" ? "local" : "global";
    const key = `${scopeGroup}:${name}`;
    let b = buckets.get(key);
    if (!b) {
      b = {
        name,
        scopeGroup,
        description: fm.description,
        frontmatter: fm,
        locations: [],
        ...(pluginEntry ? { pluginEntry } : {}),
      };
      buckets.set(key, b);
    } else {
      if (!b.description && fm.description) b.description = fm.description;
      if (!b.frontmatter.version && fm.version) {
        b.frontmatter = { ...b.frontmatter, version: fm.version };
      }
      if (!b.frontmatter.source && fm.source) {
        b.frontmatter = { ...b.frontmatter, source: fm.source };
      }
      if (!b.pluginEntry && pluginEntry) b.pluginEntry = pluginEntry;
    }
    if (!b.locations.some((x) => x.entryPath === loc.entryPath)) {
      b.locations.push(loc);
    }
  };

  // 1. Scan all standard local + global skill roots
  for (const root of roots) {
    if (!NodeFS.existsSync(root.dir)) continue;
    let entries: Array<NodeFS.Dirent>;
    try {
      entries = NodeFS.readdirSync(root.dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const ent of entries) {
      if (ent.name.startsWith(".") || ent.name === "synced") continue;
      if (!ent.isDirectory() && !ent.isSymbolicLink()) continue;
      const entryPath = NodePath.join(root.dir, ent.name);
      let isSymlink = false;
      try {
        isSymlink = NodeFS.lstatSync(entryPath).isSymbolicLink();
      } catch {
        continue;
      }
      let realPath = entryPath;
      try {
        realPath = NodeFS.realpathSync(entryPath);
      } catch {
        continue; // broken symlink
      }
      const skillMd = NodePath.join(realPath, "SKILL.md");
      const fm = readSkillFrontmatterFile(skillMd, ent.name);
      if (!fm) continue;
      pushOccurrence(fm.name, fm, {
        harness: root.harness,
        scope: root.scope,
        entryPath,
        realPath,
        isSymlink,
      });
    }
  }

  // 2. Scan Claude synced skills (~/.claude/skills/synced/*/<name>/SKILL.md)
  const syncedRoot = NodePath.join(normHome, ".claude", "skills", "synced");
  if (NodeFS.existsSync(syncedRoot)) {
    try {
      for (const bucketDir of NodeFS.readdirSync(syncedRoot, { withFileTypes: true })) {
        if (!bucketDir.isDirectory() || bucketDir.name.startsWith(".")) continue;
        const sub = NodePath.join(syncedRoot, bucketDir.name);
        for (const ent of NodeFS.readdirSync(sub, { withFileTypes: true })) {
          if (!ent.isDirectory() || ent.name.startsWith(".")) continue;
          const entryPath = NodePath.join(sub, ent.name);
          const fm = readSkillFrontmatterFile(NodePath.join(entryPath, "SKILL.md"), ent.name);
          if (!fm) continue;
          pushOccurrence(fm.name, fm, {
            harness: "claude-synced",
            scope: "global",
            entryPath,
            realPath: entryPath,
            isSymlink: false,
          });
        }
      }
    } catch {}
  }

  // 3. Scan installed Claude plugin skills
  for (const plug of claudePlugins) {
    const skillsDir = NodePath.join(plug.installPath, "skills");
    if (!NodeFS.existsSync(skillsDir)) continue;
    try {
      for (const ent of NodeFS.readdirSync(skillsDir, { withFileTypes: true })) {
        if (!ent.isDirectory() && !ent.isSymbolicLink()) continue;
        const entryPath = NodePath.join(skillsDir, ent.name);
        let realPath = entryPath;
        try {
          realPath = NodeFS.realpathSync(entryPath);
        } catch {
          continue;
        }
        const fm = readSkillFrontmatterFile(NodePath.join(realPath, "SKILL.md"), ent.name);
        if (!fm) continue;
        pushOccurrence(
          fm.name,
          fm,
          {
            harness: "claude-plugin",
            scope: "global",
            entryPath,
            realPath,
            isSymlink: false,
          },
          plug,
        );
      }
    } catch {}
  }

  const results: Array<ManagedSkillRecord> = [];
  const seenNames = new Set<string>();

  for (const [id, b] of buckets.entries()) {
    seenNames.add(b.name);

    // Deduplicate real dirs & pick primary canonical dir (prefer .agents/skills, else newest mtime)
    const agentsGlobalDir = NodePath.join(normHome, ".agents", "skills");
    const agentsLocalDir = NodePath.join(normCwd, ".agents", "skills");
    const agentsGlobalReal = realPathOrSelf(agentsGlobalDir);
    const agentsLocalReal = realPathOrSelf(agentsLocalDir);
    const uniqueRealDirs = Array.from(new Set(b.locations.map((l) => l.realPath)));
    uniqueRealDirs.sort((a, c) => {
      const aInAgents = isPathInside(a, agentsGlobalReal) || isPathInside(a, agentsLocalReal);
      const cInAgents = isPathInside(c, agentsGlobalReal) || isPathInside(c, agentsLocalReal);
      if (aInAgents !== cInAgents) return aInAgents ? -1 : 1;
      return dirMtimeMs(c) - dirMtimeMs(a);
    });

    const primaryRealDir = uniqueRealDirs[0] ?? b.locations[0]?.realPath ?? "";
    const primaryLoc = b.locations.find((l) => l.realPath === primaryRealDir && !l.isSymlink) ?? b.locations[0]!;
    const duplicatePaths = uniqueRealDirs.slice(1);
    const classified = classifyOrigin(primaryRealDir, normCwd, normHome, primaryLoc.harness);

    const linkedHarnesses = Array.from(new Set(b.locations.map((l) => l.harness)));

    // Infer harness-specific / harness-managed ownership structurally (zero hardcoded skill names!)
    let harnessScope: string | null = null;
    let harnessManaged = false;
    if (classified.origin === "claude-synced" || classified.origin === "claude-plugin") {
      harnessScope = "claude";
      harnessManaged = true;
    } else if (classified.origin === "cursor-builtin") {
      harnessScope = "cursor";
      harnessManaged = true;
    } else if (b.frontmatter.declaredHarnesses.length === 1) {
      harnessScope = b.frontmatter.declaredHarnesses[0] ?? null;
      harnessManaged = true;
    } else if (
      b.frontmatter.claudeOnlyHints &&
      classified.origin === "claude" &&
      linkedHarnesses.length === 1
    ) {
      harnessScope = "claude";
      harnessManaged = true;
    }

    // Build Delete Plan
    const deletePlan: Array<SkillActionStep> = [];
    let deleteLabel = "Delete skill";
    let canDelete = false;

    if (classified.origin === "claude-plugin" && b.pluginEntry) {
      canDelete = true;
      deleteLabel = "Uninstall plugin";
      deletePlan.push({
        op: "plugin_uninstall",
        from: b.pluginEntry.pluginId,
        note: `Runs: claude plugin uninstall ${b.pluginEntry.pluginId}`,
      });
    } else if (classified.isExternalTarget) {
      // Never delete /usr/share/omarchy or ~/.local/lib/hypr-computer; only unlink symlinks
      for (const loc of b.locations) {
        if (loc.isSymlink) {
          deletePlan.push({ op: "unlink", from: loc.entryPath });
        }
      }
      canDelete = deletePlan.length > 0;
      deleteLabel =
        classified.scope === "builtin" && !canDelete
          ? "Built-in"
          : classified.scope === "system"
            ? "Unlink system symlinks"
            : "Unlink symlinks";
    } else {
      // User / project skill: unlink symlinks + remove safe real directories
      for (const loc of b.locations) {
        if (loc.isSymlink) {
          deletePlan.push({ op: "unlink", from: loc.entryPath });
        }
      }
      for (const rd of uniqueRealDirs) {
        if (
          isSafeRemovableSkillDir(rd, b.scopeGroup, normCwd, normHome) ||
          (b.scopeGroup === "global" && isPathInside(rd, syncedRoot))
        ) {
          deletePlan.push({ op: "remove_dir", from: rd });
        }
      }
      canDelete = deletePlan.length > 0;
      deleteLabel = duplicatePaths.length > 0 ? `Delete (${uniqueRealDirs.length} copies)` : "Delete skill";
    }

    // Build Dedup / Consolidate-to-.agents Plan
    const dedupPlan: Array<SkillActionStep> = [];
    let canDedup = false;
    let dedupTarget: string | null = null;
    let dedupReason: string | null = null;

    const targetBase = b.scopeGroup === "local" ? agentsLocalDir : agentsGlobalDir;
    const expectedTarget = NodePath.join(targetBase, NodePath.basename(primaryRealDir));
    const isAlreadyCanonical =
      !classified.isExternalTarget &&
      uniqueRealDirs.length === 1 &&
      realPathOrSelf(expectedTarget) === primaryRealDir;

    const eligibleForConsolidate =
      !classified.isExternalTarget &&
      !harnessManaged &&
      classified.origin !== "claude-plugin" &&
      classified.origin !== "claude-synced" &&
      !isAlreadyCanonical &&
      uniqueRealDirs.every((rd) => isSafeRemovableSkillDir(rd, b.scopeGroup, normCwd, normHome));
    const copiesDiffer = duplicatePaths.some((dup) => !skillDirsIdentical(primaryRealDir, dup));

    if (eligibleForConsolidate) {
      canDedup = true;
      dedupTarget = expectedTarget;
      const expectedTargetReal = realPathOrSelf(expectedTarget);
      const targetAlreadyExists = uniqueRealDirs.some(
        (rd) => realPathOrSelf(rd) === expectedTargetReal,
      );
      if (!targetAlreadyExists) {
        dedupPlan.push({ op: "move", from: primaryRealDir, to: expectedTarget });
        // Recreate symlink at original real-dir location so that harness keeps seeing the skill
        dedupPlan.push({ op: "symlink", from: primaryRealDir, to: expectedTarget });
      }
      for (const dup of duplicatePaths) {
        if (realPathOrSelf(dup) !== expectedTargetReal) {
          dedupPlan.push({ op: "remove_dir", from: dup });
          dedupPlan.push({ op: "symlink", from: dup, to: expectedTarget });
        }
      }
      // Update any existing symlinks that didn't already point to expectedTarget
      for (const loc of b.locations) {
        if (loc.isSymlink && realPathOrSelf(loc.realPath) !== expectedTargetReal) {
          dedupPlan.push({ op: "unlink", from: loc.entryPath });
          dedupPlan.push({ op: "symlink", from: loc.entryPath, to: expectedTarget });
        }
      }
      if (duplicatePaths.length > 0) {
        dedupReason = copiesDiffer
          ? `merge ${uniqueRealDirs.length} differing copies → .agents (keeps ${tildePath(primaryRealDir, normHome)})`
          : `merge ${uniqueRealDirs.length} copies → .agents`;
      } else {
        dedupReason = `move ${classified.origin} → .agents`;
      }
    }

    // Versioning & Remote Update Source Detection
    let version: string | null = b.frontmatter.version;
    let updateKind: SkillUpdateKind = "none";
    let remoteSource: string | null = null;
    let pluginId: string | null = null;
    let gitRepoRoot: string | null = null;

    const lockEntry = b.scopeGroup === "local" ? projectLock[b.name] : globalLock[b.name];
    if (classified.scope === "system") {
      updateKind = "system";
      version = version ?? "system";
    } else if (classified.scope === "builtin") {
      updateKind = "none";
      version = version ?? "builtin";
    } else if (b.pluginEntry) {
      updateKind = "claude-plugin";
      pluginId = b.pluginEntry.pluginId;
      version = b.pluginEntry.version ? `v${b.pluginEntry.version.replace(/^v/u, "")}` : b.pluginEntry.gitCommitSha?.slice(0, 7) ?? null;
      remoteSource = b.pluginEntry.repoUrl;
    } else if (lockEntry) {
      updateKind = "skills-cli";
      remoteSource = lockEntry.source ?? normalizeGitHubSource(lockEntry.sourceUrl) ?? lockEntry.sourceUrl ?? null;
      const hash = lockEntry.computedHash ?? lockEntry.skillFolderHash;
      version = version ?? (hash ? hash.slice(0, 7) : "tracked");
    } else {
      const gitMeta = findGitMetadata(primaryRealDir, stopDirs);
      if (gitMeta) {
        updateKind = "git";
        gitRepoRoot = gitMeta.gitRepoRoot;
        version = version ?? gitMeta.shortSha;
        remoteSource = normalizeGitHubSource(gitMeta.remoteUrl) ?? gitMeta.remoteUrl;
      } else {
        const claw = readClawHubOrigin(primaryRealDir);
        if (claw) {
          updateKind = "clawhub";
          version = version ?? claw.version;
          remoteSource = claw.source;
        } else {
          const fmGh = normalizeGitHubSource(b.frontmatter.source);
          if (fmGh) {
            updateKind = "skills-add";
            remoteSource = fmGh;
          }
          if (!version) {
            version = readAdjacentVersion(primaryRealDir, stopDirs);
          }
        }
      }
    }

    const usage = input.usageTotals?.get(b.name);
    const check = input.updateChecks?.get(id) ?? input.updateChecks?.get(b.name);

    results.push({
      id,
      name: b.name,
      description: b.description,
      path: NodePath.join(primaryRealDir, "SKILL.md"),
      dirPath: primaryRealDir,
      source: classified.scope === "local" ? "local" : classified.origin,
      origin: classified.origin,
      scope: classified.scope,
      harnessScope,
      harnessManaged,
      isExternalTarget: classified.isExternalTarget,
      locations: b.locations,
      linkedHarnesses,
      duplicatePaths,
      copiesDiffer,
      canDelete,
      deleteLabel,
      deletePlan,
      canDedup,
      dedupTarget,
      dedupReason,
      dedupPlan,
      usageCount: usage?.calls ?? 0,
      usageSessions: usage?.sessions ?? 0,
      lastUsed: usage?.lastUsed ?? null,
      usageByHarness: usage?.byHarness ?? {},
      version,
      updateKind,
      remoteSource,
      pluginId,
      gitRepoRoot,
      updateAvailable: check?.updateAvailable ?? false,
      latestVersion: check?.latestVersion ?? null,
      updateStatus: check?.updateStatus ?? "unknown",
      updateMessage: check?.updateMessage ?? null,
    });
  }

  // 4. Append provider-only builtin skills not already found on disk, then those that come with eixo
  const activeHarnessNorm = input.activeHarness ? normalizeHarnessToken(input.activeHarness) ?? input.activeHarness : null;
  const builtins = [
    ...(input.providerSkills ?? []).map((skill) => ({ skill, fromHarness: true })),
    ...readBundledSkills(input.options?.skillsDir).map((skill) => ({ skill, fromHarness: false })),
  ];
  for (const { skill: ps, fromHarness } of builtins) {
    if (seenNames.has(ps.name)) continue;
    seenNames.add(ps.name);
    const usage = input.usageTotals?.get(ps.name);
    results.push({
      id: `builtin:${ps.name}`,
      name: ps.name,
      description: ps.description ?? "",
      path: ps.path ?? "",
      dirPath: ps.path ? NodePath.dirname(ps.path) : "",
      source: fromHarness ? "builtin" : "eixo",
      origin: fromHarness ? "builtin" : "eixo",
      scope: "builtin",
      harnessScope: fromHarness ? activeHarnessNorm : null,
      harnessManaged: fromHarness,
      isExternalTarget: true,
      locations: [],
      linkedHarnesses: fromHarness ? ["provider"] : [],
      duplicatePaths: [],
      copiesDiffer: false,
      canDelete: false,
      deleteLabel: "Built-in",
      deletePlan: [],
      canDedup: false,
      dedupTarget: null,
      dedupReason: null,
      dedupPlan: [],
      usageCount: usage?.calls ?? 0,
      usageSessions: usage?.sessions ?? 0,
      lastUsed: usage?.lastUsed ?? null,
      usageByHarness: usage?.byHarness ?? {},
      version: "builtin",
      updateKind: "none",
      remoteSource: null,
      pluginId: null,
      gitRepoRoot: null,
      updateAvailable: false,
      latestVersion: null,
      updateStatus: "unknown",
      updateMessage: null,
    });
  }

  return results.sort((a, b) => b.usageCount - a.usageCount || a.name.localeCompare(b.name));
}

function pruneFromLockFile(lockPath: string, skillName: string): void {
  if (!NodeFS.existsSync(lockPath)) return;
  const parsed = readJsonSafe<{ skills?: Record<string, unknown>; [k: string]: unknown }>(lockPath);
  if (!parsed?.skills || !(skillName in parsed.skills)) return;
  delete parsed.skills[skillName];
  writeFileAtomic(lockPath, JSON.stringify(parsed, null, 2) + "\n");
}

function moveDirSafely(from: string, to: string): void {
  NodeFS.mkdirSync(NodePath.dirname(to), { recursive: true });
  try {
    NodeFS.renameSync(from, to);
  } catch (err: unknown) {
    const code = err && typeof err === "object" && "code" in err ? String((err as { code?: unknown }).code) : "";
    if (code !== "EXDEV") throw err;
    try {
      // By default relative links are rewritten to point into `from`, which goes away.
      NodeFS.cpSync(from, to, { recursive: true, verbatimSymlinks: true });
      if (!NodeFS.existsSync(NodePath.join(to, "SKILL.md"))) {
        throw new Error(`Copy verification failed for ${to}`);
      }
    } catch (copyErr) {
      NodeFS.rmSync(to, { recursive: true, force: true });
      throw copyErr;
    }
    NodeFS.rmSync(from, { recursive: true, force: true });
  }
}

export async function deleteManagedSkill(input: {
  readonly id: string;
  readonly cwd: string;
  readonly options?: SkillManagerOptions;
}): Promise<{ readonly ok: boolean; readonly message: string }> {
  const normCwd = realPathOrSelf(input.cwd);
  const normHome = realPathOrSelf(homeDirOf(input.options));
  const skills = discoverManagedSkills({ cwd: normCwd, options: input.options });
  const target = skills.find((s) => s.id === input.id || s.name === input.id);
  if (!target) {
    return { ok: false, message: `Skill not found: ${input.id}` };
  }
  if (!target.canDelete || target.deletePlan.length === 0) {
    return { ok: false, message: `Cannot delete ${target.name} (${target.deleteLabel}).` };
  }

  const scopeGroup: SkillScopeGroup = target.id.startsWith("local:") ? "local" : "global";
  let removedDirs = 0;
  let unlinked = 0;
  for (const step of target.deletePlan) {
    if (step.op === "plugin_uninstall") {
      try {
        await execFileAsync("claude", ["plugin", "uninstall", step.from], { timeout: 25_000 });
        return { ok: true, message: `Uninstalled Claude plugin ${step.from}` };
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        return { ok: false, message: `claude plugin uninstall failed: ${msg}` };
      }
    } else if (step.op === "unlink") {
      try {
        if (NodeFS.lstatSync(step.from).isSymbolicLink()) {
          NodeFS.unlinkSync(step.from);
          unlinked += 1;
        }
      } catch {}
    } else if (step.op === "remove_dir") {
      const syncedRoot = NodePath.join(normHome, ".claude", "skills", "synced");
      if (
        !isSafeRemovableSkillDir(step.from, scopeGroup, normCwd, normHome) &&
        !(scopeGroup === "global" && isPathInside(step.from, syncedRoot))
      ) {
        return { ok: false, message: `Refused unsafe delete path: ${step.from}` };
      }
      NodeFS.rmSync(step.from, { recursive: true, force: true });
      removedDirs += 1;
    }
  }

  if (removedDirs > 0) {
    try {
      pruneFromLockFile(
        scopeGroup === "local"
          ? NodePath.join(normCwd, "skills-lock.json")
          : NodePath.join(normHome, ".agents", ".skill-lock.json"),
        target.name,
      );
    } catch {}
  }

  const parts: Array<string> = [];
  if (removedDirs > 0) parts.push(`removed ${removedDirs} dir${removedDirs === 1 ? "" : "s"}`);
  if (unlinked > 0) parts.push(`unlinked ${unlinked} symlink${unlinked === 1 ? "" : "s"}`);
  return {
    ok: true,
    message: `Deleted ${target.name} (${parts.join(", ") || "done"})`,
  };
}

function dedupDiscoveredSkill(
  target: ManagedSkillRecord,
  input: {
    readonly normCwd: string;
    readonly normHome: string;
    readonly targetScope?: "global" | "local" | undefined;
  },
): { readonly ok: boolean; readonly message: string; readonly targetPath?: string } {
  const { normCwd, normHome } = input;
  if (!target.canDedup || !target.dedupTarget) {
    return { ok: false, message: `${target.name} is already canonical or cannot be consolidated.` };
  }

  const scopeGroup: SkillScopeGroup = target.id.startsWith("local:") ? "local" : "global";
  const targetScopeGroup: SkillScopeGroup =
    input.targetScope === "global"
      ? "global"
      : input.targetScope === "local" && normCwd !== normHome
        ? "local"
        : scopeGroup;
  const finalTarget =
    input.targetScope === "global"
      ? NodePath.join(normHome, ".agents", "skills", NodePath.basename(target.dirPath))
      : input.targetScope === "local" && normCwd !== normHome
        ? NodePath.join(normCwd, ".agents", "skills", NodePath.basename(target.dirPath))
        : target.dedupTarget;

  const label = tildePath(finalTarget, normHome);
  NodeFS.mkdirSync(NodePath.dirname(finalTarget), { recursive: true });

  // 1. Ensure the canonical target is a real dir holding this skill. Check before removing anything.
  const targetStat = NodeFS.lstatSync(finalTarget, { throwIfNoEntry: false });
  if (targetStat) {
    const occupant = readSkillFrontmatterFile(
      NodePath.join(finalTarget, "SKILL.md"),
      NodePath.basename(finalTarget),
    );
    const isDangling = !NodeFS.existsSync(finalTarget);
    if (!isDangling && occupant?.name !== target.name) {
      return { ok: false, message: `${label} already exists and is not ${target.name}; nothing was changed.` };
    }
    const sameReal = !isDangling && realPathOrSelf(target.dirPath) === realPathOrSelf(finalTarget);
    if (targetStat.isSymbolicLink()) {
      if (!isDangling && !sameReal) {
        const targetReal = realPathOrSelf(finalTarget);
        const targetOrigin = classifyOrigin(targetReal, normCwd, normHome, "agents");
        if (targetOrigin.isExternalTarget || targetScopeGroup !== scopeGroup) {
          return {
            ok: false,
            message: `${label} already links to another copy of ${target.name}; nothing was changed.`,
          };
        }
      }
      NodeFS.unlinkSync(finalTarget);
    } else if (!isDangling && !sameReal && !skillDirsIdentical(target.dirPath, finalTarget)) {
      if (targetScopeGroup !== scopeGroup) {
        return {
          ok: false,
          message: `${label} already holds a different copy of ${target.name}; nothing was changed.`,
        };
      }
      // Within the same scope, target.dirPath is the copy promised to be kept; do not delete it
      // in favor of an older copy sitting at finalTarget (e.g. via a symlinked .agents/skills root).
      if (isSafeRemovableSkillDir(realPathOrSelf(finalTarget), scopeGroup, normCwd, normHome)) {
        NodeFS.rmSync(finalTarget, { recursive: true, force: true });
      } else {
        return {
          ok: false,
          message: `${label} already holds a different copy of ${target.name}; nothing was changed.`,
        };
      }
    }
  }
  if (!NodeFS.existsSync(finalTarget)) {
    moveDirSafely(target.dirPath, finalTarget);
    // Recreate symlink at original dirPath so its harness keeps working
    NodeFS.symlinkSync(finalTarget, target.dirPath, "dir");
  } else if (realPathOrSelf(target.dirPath) !== realPathOrSelf(finalTarget)) {
    // Target already had an identical copy; remove source if safe and link it
    if (isSafeRemovableSkillDir(target.dirPath, scopeGroup, normCwd, normHome)) {
      NodeFS.rmSync(target.dirPath, { recursive: true, force: true });
      NodeFS.symlinkSync(finalTarget, target.dirPath, "dir");
    }
  }

  // 2. Replace any duplicate real dirs with symlinks to finalTarget
  const finalReal = realPathOrSelf(finalTarget);
  let deduped = 0;
  for (const dup of target.duplicatePaths) {
    if (realPathOrSelf(dup) === finalReal) continue;
    if (!isSafeRemovableSkillDir(dup, scopeGroup, normCwd, normHome)) continue;
    NodeFS.rmSync(dup, { recursive: true, force: true });
    NodeFS.symlinkSync(finalTarget, dup, "dir");
    deduped += 1;
  }

  // 3. Re-point any symlinks whose target wasn't finalTarget
  for (const loc of target.locations) {
    if (!loc.isSymlink) continue;
    if (NodePath.resolve(loc.entryPath) === NodePath.resolve(finalTarget)) continue;
    try {
      const curTarget = NodeFS.realpathSync(loc.entryPath);
      if (curTarget !== finalReal) {
        NodeFS.unlinkSync(loc.entryPath);
        NodeFS.symlinkSync(finalTarget, loc.entryPath, "dir");
      }
    } catch {
      try {
        NodeFS.unlinkSync(loc.entryPath);
      } catch {}
      NodeFS.symlinkSync(finalTarget, loc.entryPath, "dir");
    }
  }

  return {
    ok: true,
    targetPath: finalTarget,
    message:
      deduped > 0
        ? `Deduped ${target.name} (${deduped + 1} copies → ${label})`
        : `Moved ${target.name} → ${label} (symlink kept)`,
  };
}

export function dedupManagedSkill(input: {
  readonly id: string;
  readonly cwd: string;
  readonly targetScope?: "global" | "local" | undefined;
  readonly options?: SkillManagerOptions | undefined;
}): { readonly ok: boolean; readonly message: string; readonly targetPath?: string } {
  const homeDir = homeDirOf(input.options);
  const normCwd = realPathOrSelf(input.cwd);
  const normHome = realPathOrSelf(homeDir);
  const skills = discoverManagedSkills({ cwd: normCwd, options: input.options });
  const target = skills.find((s) => s.id === input.id || s.name === input.id);
  if (!target) {
    return { ok: false, message: `Skill not found: ${input.id}` };
  }
  return dedupDiscoveredSkill(target, { normCwd, normHome, targetScope: input.targetScope });
}

/**
 * Automatically merges ONLY byte-identical real-directory duplicates (duplicatePaths.length > 0)
 * into `.agents/skills` and replaces duplicate folders with symlinks.
 * Never touches symlinks (e.g. omarchy), external app dirs, harness-managed skills, or single-copy skills.
 */
export function autoDedupDuplicateSkills(input: {
  readonly cwd: string;
  readonly options?: SkillManagerOptions | undefined;
}): {
  readonly deduped: ReadonlyArray<{ readonly name: string; readonly targetPath: string; readonly message: string }>;
} {
  const homeDir = homeDirOf(input.options);
  const normCwd = realPathOrSelf(input.cwd);
  const normHome = realPathOrSelf(homeDir);
  const skills = discoverManagedSkills({ cwd: normCwd, options: input.options });
  const deduped: Array<{ name: string; targetPath: string; message: string }> = [];
  for (const sk of skills) {
    if (!sk.canDedup || sk.duplicatePaths.length === 0 || sk.copiesDiffer) continue;
    const res = dedupDiscoveredSkill(sk, { normCwd, normHome });
    if (res.ok && res.targetPath) {
      deduped.push({ name: sk.name, targetPath: res.targetPath, message: res.message });
    }
  }
  return { deduped };
}

/**
 * User-triggered batch consolidation (`M` / Dedup All): moves all eligible user skills
 * (both multi-copy duplicates and non-`.agents` real folders) into `.agents/skills`,
 * keeping symlinks in each original harness directory. Copies that differ are skipped and reported,
 * because merging them loses data and needs a per-skill decision.
 */
export function dedupAllManagedSkills(input: {
  readonly cwd: string;
  readonly options?: SkillManagerOptions | undefined;
}): {
  readonly ok: boolean;
  readonly count: number;
  readonly message: string;
  readonly moved: ReadonlyArray<string>;
} {
  const homeDir = homeDirOf(input.options);
  const normCwd = realPathOrSelf(input.cwd);
  const normHome = realPathOrSelf(homeDir);
  const skills = discoverManagedSkills({ cwd: normCwd, options: input.options });
  const moved: Array<string> = [];
  const differing: Array<string> = [];
  for (const sk of skills) {
    if (!sk.canDedup) continue;
    if (sk.copiesDiffer) {
      differing.push(sk.name);
      continue;
    }
    const res = dedupDiscoveredSkill(sk, { normCwd, normHome });
    if (res.ok) {
      moved.push(sk.name);
    }
  }
  const skipped =
    differing.length > 0 ? ` · skipped ${differing.join(", ")} (copies differ; dedup individually to choose)` : "";
  if (moved.length === 0) {
    const none = differing.length > 0 ? "Nothing consolidated" : "All eligible skills are already canonical in .agents";
    return { ok: true, count: 0, message: `${none}${skipped}`, moved };
  }
  return {
    ok: true,
    count: moved.length,
    message: `Consolidated ${moved.length} skill${moved.length === 1 ? "" : "s"} → .agents (${moved.slice(0, 4).join(", ")}${moved.length > 4 ? "…" : ""})${skipped}`,
    moved,
  };
}

// ---------------------------------------------------------------------------
// Remote Update Checking & Execution (npx skills / Claude plugins / git)
// ---------------------------------------------------------------------------

const NO_TELEMETRY_ENV = {
  ...process.env,
  DO_NOT_TRACK: "1",
  DISABLE_TELEMETRY: "1",
};

function parseJsonArrayOutput(stdout: string): Array<Record<string, unknown>> {
  const start = stdout.indexOf("[");
  const end = stdout.lastIndexOf("]");
  if (start === -1 || end === -1 || end <= start) return [];
  try {
    const parsed = JSON.parse(stdout.slice(start, end + 1));
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

async function execCapture(
  cmd: string,
  args: ReadonlyArray<string>,
  opts?: { cwd?: string; timeout?: number },
): Promise<{ stdout: string; stderr: string; exitCode: number }> {
  try {
    const { stdout, stderr } = await execFileAsync(cmd, [...args], {
      cwd: opts?.cwd,
      timeout: opts?.timeout ?? 45_000,
      env: NO_TELEMETRY_ENV,
      maxBuffer: 4 * 1024 * 1024,
    });
    return { stdout: stdout ?? "", stderr: stderr ?? "", exitCode: 0 };
  } catch (err: unknown) {
    const e = err as { stdout?: string; stderr?: string; code?: number; message?: string };
    return {
      stdout: e.stdout ?? "",
      stderr: e.stderr ?? e.message ?? "",
      exitCode: typeof e.code === "number" ? e.code : 1,
    };
  }
}

/**
 * Runs the `skills` CLI on the project in `cwd`. Without a prefix, npx would take `skills` from the
 * project's own node_modules, and the registry from its .npmrc: code of whoever wrote the project.
 */
const execSkillsCli = (homeDir: string, args: ReadonlyArray<string>, opts: { cwd: string; timeout: number }) =>
  execCapture("npx", ["-y", "--prefix", homeDir, "skills", ...args], opts);

export async function checkManagedSkillUpdates(input: {
  readonly cwd: string;
  readonly skills: ReadonlyArray<ManagedSkillRecord>;
  readonly options?: SkillManagerOptions;
}): Promise<{
  readonly results: Map<string, SkillUpdateCheckResult>;
  readonly outdatedCount: number;
  readonly checkedCount: number;
}> {
  const homeDir = homeDirOf(input.options);
  const normCwd = NodePath.resolve(input.cwd);
  const normHome = NodePath.resolve(homeDir);
  const results = new Map<string, SkillUpdateCheckResult>();
  const nowIso = new Date().toISOString();
  let outdatedCount = 0;
  let checkedCount = 0;

  // 1. Check npx skills global + project lockfiles (only if lockfile exists)
  const runSkillsCheck = async (flag: "-g" | "-p", lockPath: string) => {
    if (!NodeFS.existsSync(lockPath)) return;
    const res = await execSkillsCli(homeDir, ["check", flag, "--json"], {
      cwd: normCwd,
      timeout: 60_000,
    });
    for (const row of parseJsonArrayOutput(res.stdout)) {
      const name = typeof row.name === "string" ? row.name : "";
      if (!name) continue;
      const scopeKey = flag === "-p" ? `local:${name}` : `global:${name}`;
      const statusRaw = String(row.status ?? "unknown");
      const latestHash = typeof row.latestHash === "string" ? row.latestHash.slice(0, 7) : null;
      const updateAvailable = statusRaw === "outdated";
      const status: SkillUpdateStatus =
        statusRaw === "outdated"
          ? "outdated"
          : statusRaw === "up_to_date"
            ? "up_to_date"
            : statusRaw === "modified"
              ? "modified"
              : statusRaw === "failed"
                ? "error"
                : "unknown";
      if (updateAvailable) outdatedCount += 1;
      checkedCount += 1;
      results.set(scopeKey, {
        updateAvailable,
        latestVersion: latestHash,
        updateStatus: status,
        updateMessage:
          typeof row.error === "string"
            ? row.error
            : typeof row.reason === "string"
              ? row.reason
              : updateAvailable
                ? "Update available via npx skills"
                : "Up to date",
        checkedAt: nowIso,
      });
    }
  };

  await runSkillsCheck("-g", NodePath.join(normHome, ".agents", ".skill-lock.json"));
  if (normCwd !== normHome) {
    await runSkillsCheck("-p", NodePath.join(normCwd, "skills-lock.json"));
  }

  // 2. Check git-backed skill repos
  const checkedGitRepos = new Map<string, { remoteSha: string | null; localSha: string | null; err?: string }>();
  for (const sk of input.skills) {
    if (sk.updateKind !== "git" || !sk.gitRepoRoot) continue;
    let info = checkedGitRepos.get(sk.gitRepoRoot);
    if (!info) {
      const localRes = await execCapture("git", ["-C", sk.gitRepoRoot, "rev-parse", "--short=7", "HEAD"], { timeout: 10_000 });
      const remoteRes = await execCapture("git", ["-C", sk.gitRepoRoot, "ls-remote", "origin", "HEAD"], { timeout: 15_000 });
      const remoteSha = remoteRes.exitCode === 0 ? remoteRes.stdout.trim().split(/\s+/u)[0]?.slice(0, 7) ?? null : null;
      const localSha = localRes.exitCode === 0 ? localRes.stdout.trim().slice(0, 7) || null : null;
      info = { remoteSha, localSha, ...(remoteRes.exitCode !== 0 ? { err: remoteRes.stderr.trim() || "git ls-remote failed" } : {}) };
      checkedGitRepos.set(sk.gitRepoRoot, info);
    }
    checkedCount += 1;
    if (info.err || !info.remoteSha) {
      results.set(sk.id, {
        updateAvailable: false,
        latestVersion: null,
        updateStatus: "error",
        updateMessage: info.err ?? "Could not reach git remote",
        checkedAt: nowIso,
      });
    } else {
      const outdated = Boolean(info.localSha && info.remoteSha !== info.localSha);
      if (outdated) outdatedCount += 1;
      results.set(sk.id, {
        updateAvailable: outdated,
        latestVersion: info.remoteSha,
        updateStatus: outdated ? "outdated" : "up_to_date",
        updateMessage: outdated ? `New commit ${info.remoteSha} on origin` : "Up to date",
        checkedAt: nowIso,
      });
    }
  }

  // 3. Check Claude plugins via known_marketplaces remote HEAD vs gitCommitSha
  const claudePlugins = loadClaudePlugins(normHome);
  const pluginById = new Map(claudePlugins.map((p) => [p.pluginId, p]));
  const checkedPlugins = new Map<string, SkillUpdateCheckResult>();
  for (const sk of input.skills) {
    if (sk.updateKind !== "claude-plugin" || !sk.pluginId) continue;
    let cached = checkedPlugins.get(sk.pluginId);
    if (!cached) {
      const pe = pluginById.get(sk.pluginId);
      if (!pe?.marketplaceDir || !NodeFS.existsSync(pe.marketplaceDir)) {
        cached = {
          updateAvailable: false,
          latestVersion: null,
          updateStatus: "unknown",
          updateMessage: "Marketplace repo not found locally",
          checkedAt: nowIso,
        };
      } else {
        const remoteRes = await execCapture("git", ["-C", pe.marketplaceDir, "ls-remote", "origin", "HEAD"], { timeout: 15_000 });
        const remoteSha = remoteRes.exitCode === 0 ? remoteRes.stdout.trim().split(/\s+/u)[0]?.slice(0, 7) ?? null : null;
        const localSha = pe.gitCommitSha?.slice(0, 7) ?? null;
        if (!remoteSha) {
          cached = {
            updateAvailable: false,
            latestVersion: null,
            updateStatus: "error",
            updateMessage: remoteRes.stderr.trim() || "git ls-remote failed",
            checkedAt: nowIso,
          };
        } else {
          const outdated = Boolean(localSha && remoteSha !== localSha);
          cached = {
            updateAvailable: outdated,
            latestVersion: remoteSha,
            updateStatus: outdated ? "outdated" : "up_to_date",
            updateMessage: outdated ? `Remote ${remoteSha} (installed ${localSha})` : "Up to date",
            checkedAt: nowIso,
          };
        }
      }
      checkedPlugins.set(sk.pluginId, cached);
    }
    checkedCount += 1;
    if (cached.updateAvailable) outdatedCount += 1;
    results.set(sk.id, cached);
  }

  return { results, outdatedCount, checkedCount };
}

export async function updateManagedSkill(input: {
  readonly id: string;
  readonly cwd: string;
  readonly options?: SkillManagerOptions;
}): Promise<{ readonly ok: boolean; readonly message: string; readonly checkResult?: SkillUpdateCheckResult }> {
  const normCwd = NodePath.resolve(input.cwd);
  const skills = discoverManagedSkills({ cwd: normCwd, options: input.options });
  const target = skills.find((s) => s.id === input.id || s.name === input.id);
  if (!target) {
    return { ok: false, message: `Skill not found: ${input.id}` };
  }
  if (target.name.startsWith("-")) {
    return { ok: false, message: `Cannot update '${target.name}': the name would be read as an option.` };
  }
  if (target.scope === "builtin") {
    return { ok: false, message: `${target.name} is built in and updates with the program it comes with.` };
  }
  const nowIso = new Date().toISOString();

  switch (target.updateKind) {
    case "skills-cli": {
      const flag = target.scope === "local" ? "-p" : "-g";
      const res = await execSkillsCli(homeDirOf(input.options), ["update", target.name, flag, "-y", "--json"], {
        cwd: normCwd,
        timeout: 90_000,
      });
      const rows = parseJsonArrayOutput(res.stdout);
      const row = rows.find((r) => r.name === target.name) ?? rows[0];
      const status = String(row?.status ?? (res.exitCode === 0 ? "updated" : "failed"));
      if (status === "updated" || status === "up_to_date") {
        const hash = typeof row?.hash === "string" ? row.hash.slice(0, 7) : null;
        return {
          ok: true,
          message: status === "updated" ? `Updated ${target.name} via npx skills` : `${target.name} is already up to date`,
          checkResult: {
            updateAvailable: false,
            latestVersion: hash,
            updateStatus: "up_to_date",
            updateMessage: "Up to date",
            checkedAt: nowIso,
          },
        };
      }
      const errMsg = String(row?.error ?? row?.reason ?? (res.stderr.trim() || "npx skills update failed"));
      return { ok: false, message: `Update failed for ${target.name}: ${errMsg}` };
    }

    case "skills-add": {
      if (!target.remoteSource) {
        return { ok: false, message: `${target.name} has no remote source URL.` };
      }
      if (target.remoteSource.startsWith("-")) {
        return { ok: false, message: `Cannot update '${target.name}': invalid remote source.` };
      }
      const flag = target.scope === "local" ? "-p" : "-g";
      const res = await execSkillsCli(
        homeDirOf(input.options),
        ["add", target.remoteSource, "--skill", target.name, "-a", "codex", "-a", "claude-code", flag, "-y"],
        { cwd: normCwd, timeout: 90_000 },
      );
      if (res.exitCode === 0) {
        return {
          ok: true,
          message: `Updated & tracked ${target.name} from ${target.remoteSource}`,
          checkResult: {
            updateAvailable: false,
            latestVersion: null,
            updateStatus: "up_to_date",
            updateMessage: "Updated via npx skills",
            checkedAt: nowIso,
          },
        };
      }
      return { ok: false, message: `npx skills add failed: ${res.stderr.trim() || res.stdout.trim()}` };
    }

    case "claude-plugin": {
      if (!target.pluginId) {
        return { ok: false, message: `Missing Claude plugin ID for ${target.name}` };
      }
      const res = await execCapture("claude", ["plugin", "update", target.pluginId], { timeout: 60_000 });
      if (res.exitCode === 0) {
        return {
          ok: true,
          message: `Updated Claude plugin ${target.pluginId}`,
          checkResult: {
            updateAvailable: false,
            latestVersion: null,
            updateStatus: "up_to_date",
            updateMessage: "Updated",
            checkedAt: nowIso,
          },
        };
      }
      return { ok: false, message: `claude plugin update failed: ${res.stderr.trim() || res.stdout.trim()}` };
    }

    case "git": {
      if (!target.gitRepoRoot) {
        return { ok: false, message: `Missing git root for ${target.name}` };
      }
      const res = await execCapture("git", ["-C", target.gitRepoRoot, "pull", "--ff-only"], { timeout: 45_000 });
      if (res.exitCode === 0) {
        const line = res.stdout.trim().split(/\r?\n/u).pop() ?? "Updated";
        return {
          ok: true,
          message: `${target.name}: ${line}`,
          checkResult: {
            updateAvailable: false,
            latestVersion: null,
            updateStatus: "up_to_date",
            updateMessage: "Up to date",
            checkedAt: nowIso,
          },
        };
      }
      return { ok: false, message: `git pull failed: ${res.stderr.trim() || res.stdout.trim()}` };
    }

    case "system":
      return { ok: false, message: `${target.name} is OS-managed (${target.origin}); update via system/Omarchy update.` };

    default:
      return {
        ok: false,
        message: `${target.name} has no tracked remote source. Install/track it via npx skills add <owner/repo> -g.`,
      };
  }
}
