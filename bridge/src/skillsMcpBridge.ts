import { spawn, type ChildProcessByStdio } from "node:child_process";
import * as NodeCrypto from "node:crypto";
import type { Readable, Writable } from "node:stream";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { readJsonObjectForUpdate, writeFileAtomic } from "./atomicFile.ts";
import { setBoundedMap } from "./boundedMap.ts";
import { isInside } from "./permissionPolicy.ts";
import { parseSkillFrontmatterRich } from "./skillManager.ts";

export interface McpServerRecord {
  readonly name: string;
  readonly transport:
    | { readonly type: "stdio"; readonly command: string; readonly args: ReadonlyArray<string>; readonly env?: Readonly<Record<string, string>> }
    | { readonly type: "http"; readonly url: string; readonly headers?: Readonly<Record<string, string>> };
  readonly sources: ReadonlyArray<string>;
  /** Harnesses whose own native config defines this server (loaded natively without proxying). */
  readonly nativeDrivers?: ReadonlyArray<string>;
  readonly enabled: boolean;
  readonly deferred: boolean;
  readonly builtin?: boolean;
}

export interface MergedSkillRecord {
  readonly name: string;
  readonly description: string;
  readonly path: string;
  readonly source: string;
}

export interface SearchableTool {
  readonly name: string;
  readonly description: string;
  readonly inputSchema: unknown;
  readonly isEnabled?: () => boolean;
}

interface TuiMcpConfigFile {
  mcpServers?: Record<
    string,
    {
      command?: string;
      args?: string[];
      env?: Record<string, string>;
      url?: string;
      headers?: Record<string, string>;
      enabled?: boolean;
      deferred?: boolean;
    }
  >;
}

const SKILL_FRONTMATTER_CHUNK_BYTES = 1024;
const SKILL_LIST_DESCRIPTION_CHARS = 180;

const SKILL_DIR_CACHE_TTL_MS = 5_000;
const skillDirCache = new Map<
  string,
  { readonly dirMtimeMs: number; readonly checkedAt: number; readonly source: string; readonly records: ReadonlyArray<MergedSkillRecord> }
>();

/** Reads ONLY the first 1 KB chunk of each SKILL.md to avoid loading full bodies, cached by dir mtime + TTL. */
function scanSkillDirectory(dir: string, source: string): ReadonlyArray<MergedSkillRecord> {
  let st: NodeFS.Stats;
  try {
    st = NodeFS.statSync(dir);
    if (!st.isDirectory()) return [];
  } catch {
    skillDirCache.delete(dir);
    return [];
  }
  const now = Date.now();
  const cached = skillDirCache.get(dir);
  if (
    cached &&
    cached.source === source &&
    cached.dirMtimeMs === st.mtimeMs &&
    now - cached.checkedAt < SKILL_DIR_CACHE_TTL_MS
  ) {
    return cached.records;
  }
  let entries: Array<NodeFS.Dirent>;
  try {
    entries = NodeFS.readdirSync(dir, { withFileTypes: true });
  } catch {
    return [];
  }
  const results: Array<MergedSkillRecord> = [];
  const buf = Buffer.allocUnsafe(SKILL_FRONTMATTER_CHUNK_BYTES);
  for (const ent of entries) {
    if (!ent.isDirectory() && !ent.isSymbolicLink()) continue;
    const skillPath = NodePath.join(dir, ent.name, "SKILL.md");
    let fd: number | null = null;
    try {
      fd = NodeFS.openSync(skillPath, "r");
      const bytesRead = NodeFS.readSync(fd, buf, 0, SKILL_FRONTMATTER_CHUNK_BYTES, 0);
      const chunk = buf.toString("utf8", 0, bytesRead);
      const parsed = parseSkillFrontmatterRich(chunk, ent.name);
      results.push({
        name: parsed.name,
        description: parsed.description.slice(0, SKILL_LIST_DESCRIPTION_CHARS),
        path: skillPath,
        source,
      });
    } catch {
      // Missing or unreadable SKILL.md — skip silently.
    } finally {
      if (fd !== null) {
        try {
          NodeFS.closeSync(fd);
        } catch {}
      }
    }
  }
  setBoundedMap(skillDirCache, dir, { dirMtimeMs: st.mtimeMs, checkedAt: now, source, records: results }, 64);
  return results;
}

export function listMergedSkills(
  cwd: string,
  providerSkills: ReadonlyArray<{ readonly name: string; readonly description?: string | null | undefined; readonly path?: string | null | undefined }>,
  extraSkillDirs: ReadonlyArray<{ dir: string; source: string }> = [],
): ReadonlyArray<MergedSkillRecord> {
  const byName = new Map<string, MergedSkillRecord>();
  for (const s of providerSkills) {
    byName.set(s.name, {
      name: s.name,
      description: s.description ?? "",
      path: s.path ?? "",
      source: "provider",
    });
  }
  const dirs = [
    { dir: NodePath.join(cwd, ".agents/skills"), source: "project" },
    { dir: NodePath.join(cwd, ".cursor/skills"), source: "project" },
    { dir: NodePath.join(NodeOS.homedir(), ".agents/skills"), source: "user" },
    { dir: NodePath.join(NodeOS.homedir(), ".cursor/skills"), source: "user" },
    ...extraSkillDirs,
  ];
  for (const { dir, source } of dirs) {
    for (const sk of scanSkillDirectory(dir, source)) {
      if (!byName.has(sk.name)) {
        byName.set(sk.name, sk);
      }
    }
  }
  return Array.from(byName.values()).sort((a, b) => a.name.localeCompare(b.name));
}

/**
 * Resolves a `/skill:<name> [args]` user turn using progressive disclosure:
 * - If the skill is already provider-native (`providerSkills`), never inline its SKILL.md body
 *   (and rewrite to `$<name>` on Claude/Codex where the upstream adapters natively dispatch `$skill` mentions).
 * - Otherwise, if a local/managed SKILL.md exists on disk, emit a compact file pointer instead of
 *   pasting up to 16 KB of instructions inline into the prompt.
 */
export function resolveSkillInvocationPrompt(input: {
  readonly text: string;
  readonly driverKind: string;
  readonly providerSkills: ReadonlyArray<{ readonly name: string; readonly path?: string | null | undefined }>;
  readonly findNonNativeSkillPath: (skillName: string) => { readonly name: string; readonly path: string } | null;
}): { readonly text: string; readonly skillName: string | null } {
  const match = /^\/skill:([A-Za-z0-9._:-]+)(?:\s+([\s\S]*))?$/u.exec(input.text.trim());
  if (!match?.[1]) {
    return { text: input.text, skillName: null };
  }
  const skillName = match[1];
  const skillArg = match[2]?.trim() ?? "";
  const isProviderNative = input.providerSkills.some((s) => s.name === skillName);
  if (isProviderNative) {
    if (input.driverKind === "claudeAgent" || input.driverKind === "codex" || input.driverKind === "cursor") {
      return {
        text: skillArg ? `$${skillName} ${skillArg}` : `$${skillName}`,
        skillName,
      };
    }
    return { text: input.text, skillName };
  }
  const nonNative = input.findNonNativeSkillPath(skillName);
  if (nonNative?.path) {
    return {
      text: `[The user invoked skill '${nonNative.name}'. Read and follow the instructions at: ${nonNative.path}]\n\n${skillArg || "Follow this skill."}`,
      skillName,
    };
  }
  return { text: input.text, skillName };
}

function readTuiMcpConfig(configDir: string): TuiMcpConfigFile {
  const file = NodePath.join(configDir, "mcp.json");
  try {
    const parsed = JSON.parse(NodeFS.readFileSync(file, "utf8")) as TuiMcpConfigFile;
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch {
    return {};
  }
}

export function saveTuiMcpOverride(
  configDir: string,
  name: string,
  patch: { enabled?: boolean; deferred?: boolean },
): void {
  const file = NodePath.join(configDir, "mcp.json");
  NodeFS.mkdirSync(configDir, { recursive: true, mode: 0o700 });
  try {
    NodeFS.chmodSync(configDir, 0o700);
  } catch {}
  const current = readJsonObjectForUpdate<TuiMcpConfigFile>(file);
  const servers = { ...(current.mcpServers ?? {}) };
  servers[name] = { ...(servers[name] ?? {}), ...patch };
  writeFileAtomic(file, JSON.stringify({ ...current, mcpServers: servers }, null, 2), 0o600);
}

export function mergeMcpServers(input: {
  configDir: string;
  agentServers: ReadonlyArray<{
    readonly name: string;
    readonly transport?: {
      readonly type: "stdio";
      readonly command: string;
      readonly args: ReadonlyArray<string>;
      readonly env?: ReadonlyArray<{ readonly name: string; readonly value: string }>;
    } | {
      readonly type: "http";
      readonly url: string;
      readonly headers?: ReadonlyArray<{ readonly name: string; readonly value: string }>;
    };
    readonly sources: ReadonlyArray<{ readonly agent: string; readonly driver?: string; readonly disabled?: boolean; readonly project?: string }>;
  }>;
  /** Without it, the servers of all projects are listed. */
  cwd?: string | undefined;
  sessionOverrides: ReadonlyMap<string, { enabled?: boolean; deferred?: boolean }>;
}): ReadonlyArray<McpServerRecord> {
  const map = new Map<string, McpServerRecord>();
  const tuiCfg = readTuiMcpConfig(input.configDir);

  // Claude keeps the servers of all projects in one file. Upstream writes the home folder as `~`.
  const isOffered = ({ project }: { readonly project?: string }) =>
    project === undefined || input.cwd === undefined || isInside(input.cwd, project.replace(/^~(?=\/|$)/u, NodeOS.homedir()));

  for (const { sources: allSources, ...s } of input.agentServers) {
    const sources = allSources.filter(isOffered);
    if (!s.transport || (sources.length === 0 && allSources.length > 0)) continue;
    const tr =
      s.transport.type === "stdio"
        ? {
            type: "stdio" as const,
            command: s.transport.command,
            args: [...s.transport.args],
            env: Object.fromEntries((s.transport.env ?? []).map((e) => [e.name, e.value])),
          }
        : {
            type: "http" as const,
            url: s.transport.url,
            headers: Object.fromEntries((s.transport.headers ?? []).map((h) => [h.name, h.value])),
          };
    const cfgOv = tuiCfg.mcpServers?.[s.name];
    const sesOv = input.sessionOverrides.get(s.name);
    const allDisabled = sources.length > 0 && sources.every((src) => src.disabled);
    const nativeDrivers = [
      ...new Set(
        sources
          .map((src) => src.driver)
          .filter((d): d is string => typeof d === "string" && d.length > 0),
      ),
    ];
    map.set(s.name, {
      name: s.name,
      transport: tr,
      sources: sources.map((src) => src.agent),
      ...(nativeDrivers.length > 0 ? { nativeDrivers } : {}),
      enabled: sesOv?.enabled ?? cfgOv?.enabled ?? !allDisabled,
      // Native harnesses run their own MCP servers directly by default (preserving native
      // ToolSearch, OAuth, resources, and approvals); `deferred` is opt-in per server.
      deferred: sesOv?.deferred ?? cfgOv?.deferred ?? false,
    });
  }

  for (const [name, entry] of Object.entries(tuiCfg.mcpServers ?? {})) {
    const sesOv = input.sessionOverrides.get(name);
    const existing = map.get(name);
    if (existing) {
      map.set(name, {
        ...existing,
        enabled: sesOv?.enabled ?? entry.enabled ?? existing.enabled,
        deferred: sesOv?.deferred ?? entry.deferred ?? existing.deferred,
      });
    } else if (entry.command) {
      map.set(name, {
        name,
        transport: {
          type: "stdio",
          command: entry.command,
          args: entry.args ?? [],
          ...(entry.env ? { env: entry.env } : {}),
        },
        sources: ["eixo"],
        enabled: sesOv?.enabled ?? entry.enabled ?? true,
        deferred: sesOv?.deferred ?? entry.deferred ?? false,
      });
    } else if (entry.url) {
      map.set(name, {
        name,
        transport: {
          type: "http",
          url: entry.url,
          ...(entry.headers ? { headers: entry.headers } : {}),
        },
        sources: ["eixo"],
        enabled: sesOv?.enabled ?? entry.enabled ?? true,
        deferred: sesOv?.deferred ?? entry.deferred ?? false,
      });
    }
  }

  return Array.from(map.values()).sort((a, b) => a.name.localeCompare(b.name));
}

const MAX_MCP_BUFFER_BYTES = 8 * 1024 * 1024;
export const MAX_PROXY_SCHEMA_BYTES = 8_000;
const MCP_CATALOG_FRESH_MS = 15 * 60_000;
const MCP_CATALOG_STALE_MS = 4 * 60 * 60_000;
const DEFAULT_LAZY_MCP_IDLE_MS = 5 * 60_000;

type JsonObject = Record<string, unknown>;

function isPlainObject(v: unknown): v is JsonObject {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function isNullSchema(v: unknown): boolean {
  return isPlainObject(v) && v.type === "null" && Object.keys(v).length === 1;
}

function isBareAnyOf(v: unknown): v is { anyOf: Array<unknown> } {
  return isPlainObject(v) && Array.isArray(v.anyOf) && Object.keys(v).length === 1;
}

function isJsonStringFallback(v: unknown): boolean {
  return isPlainObject(v) && v.type === "string" && v.contentMediaType === "application/json";
}

function isNonStringEnum(key: string, v: unknown): boolean {
  return key === "enum" && Array.isArray(v) && v.some((item) => typeof item !== "string");
}

function tagOf(branch: JsonObject, key: string): unknown {
  const prop = isPlainObject(branch.properties) ? branch.properties[key] : undefined;
  return isPlainObject(prop) && Array.isArray(prop.enum) && prop.enum.length === 1 ? prop.enum[0] : undefined;
}

function mergeTaggedObjects(branches: ReadonlyArray<unknown>): JsonObject | undefined {
  if (branches.length < 2) return undefined;
  const objects = branches.filter(
    (b): b is JsonObject & { properties: JsonObject } =>
      isPlainObject(b) && b.type === "object" && isPlainObject(b.properties),
  );
  if (objects.length !== branches.length) return undefined;
  const tag = Object.keys(objects[0]!.properties).find((key) => {
    const values = objects.map((obj) => tagOf(obj, key));
    return values.every((val) => val !== undefined) && new Set(values).size === values.length;
  });
  if (tag === undefined) return undefined;
  const properties: JsonObject = {
    [tag]: { type: "string", enum: objects.map((obj) => tagOf(obj, tag)) },
  };
  for (const obj of objects) {
    for (const [name, prop] of Object.entries(obj.properties)) {
      if (name === tag) continue;
      const seen = properties[name];
      if (seen === undefined) properties[name] = prop;
      else if (JSON.stringify(seen) !== JSON.stringify(prop)) {
        const opts = isPlainObject(seen) && isBareAnyOf(seen) ? seen.anyOf : [seen];
        if (!opts.some((o) => JSON.stringify(o) === JSON.stringify(prop))) {
          properties[name] = { anyOf: [...opts, prop] };
        }
      }
    }
  }
  const [first = [], ...others] = objects.map((obj) => (Array.isArray(obj.required) ? obj.required : []));
  const requiredByAll = first.filter((name) => name !== tag && others.every((req) => req.includes(name)));
  return { type: "object", properties, required: [tag, ...requiredByAll] };
}

function isObjectMap(branch: unknown): branch is JsonObject {
  return (
    isPlainObject(branch) &&
    branch.type === "object" &&
    (branch.properties === undefined ||
      (isPlainObject(branch.properties) && Object.keys(branch.properties).length === 0))
  );
}

function isArrayOfObjects(branch: unknown): boolean {
  return isPlainObject(branch) && branch.type === "array" && isPlainObject(branch.items) && branch.items.type === "object";
}

function preferObjectMapOverItemArray(branches: ReadonlyArray<unknown>): JsonObject | undefined {
  if (branches.length !== 2) return undefined;
  const objMap = branches.find(isObjectMap);
  const arr = branches.find(isArrayOfObjects);
  return objMap && arr ? objMap : undefined;
}

const SAFE_INT_BOUNDS: Record<string, number> = {
  maximum: Number.MAX_SAFE_INTEGER,
  minimum: Number.MIN_SAFE_INTEGER,
};

/**
 * Lossless JSON Schema compaction matching upstream's `advertisedJsonSchema`:
 * strips `additionalProperties: true`, JS safe-integer bounds, non-string enums,
 * nullable `anyOf` branches on optional properties, JSON-string fallbacks, and
 * collapses tagged object unions.
 */
export function compactAdvertisedJsonSchema(schema: unknown, optional = false): unknown {
  if (Array.isArray(schema)) return schema.map((item) => compactAdvertisedJsonSchema(item, false));
  if (!isPlainObject(schema)) return schema;
  const required = new Set(Array.isArray(schema.required) ? schema.required : []);
  let result: JsonObject = {};
  for (const [key, value] of Object.entries(schema)) {
    if (key === "additionalProperties" && value === true) continue;
    if (SAFE_INT_BOUNDS[key] === value) continue;
    if (isNonStringEnum(key, value)) continue;
    if (key === "$schema") continue;
    result[key] =
      key === "properties" && isPlainObject(value)
        ? Object.fromEntries(
            Object.entries(value).map(([name, prop]) => [
              name,
              compactAdvertisedJsonSchema(prop, !required.has(name)),
            ]),
          )
        : compactAdvertisedJsonSchema(value, false);
  }
  if (Array.isArray(result.anyOf)) {
    const branches = result.anyOf
      .flatMap((b) => (isBareAnyOf(b) ? b.anyOf : [b]))
      .filter((b) => !(optional && isNullSchema(b)) && !isJsonStringFallback(b))
      .filter((b, idx, all) => all.findIndex((other) => JSON.stringify(other) === JSON.stringify(b)) === idx);
    const { anyOf: _anyOf, ...rest } = result;
    const collapsed =
      branches.length === 1
        ? branches[0]
        : (mergeTaggedObjects(branches) ?? preferObjectMapOverItemArray(branches));
    result = isPlainObject(collapsed) ? { ...collapsed, ...rest } : { ...rest, anyOf: branches };
  }
  return result;
}

export interface BudgetedToolSearchEntry {
  readonly name: string;
  readonly description: string;
  readonly inputSchema?: unknown;
  readonly schemaOmitted?: boolean;
}

/**
 * Enforces upstream's 8 KB schema budget on `tool_search` results so searching deferred MCP
 * servers cannot flood the model's context with huge tool schemas.
 */
export function budgetToolSearchResults(
  found: ReadonlyArray<{ readonly name: string; readonly description?: string; readonly inputSchema?: unknown }>,
  maxSchemaBytes = MAX_PROXY_SCHEMA_BYTES,
): { readonly tools: ReadonlyArray<BudgetedToolSearchEntry>; readonly truncatedSchemas: number } {
  let schemaBytes = 0;
  let truncatedSchemas = 0;
  const tools: Array<BudgetedToolSearchEntry> = [];
  for (const item of found) {
    const desc = (item.description ?? "").slice(0, 300);
    const compacted = item.inputSchema !== undefined ? compactAdvertisedJsonSchema(item.inputSchema) : undefined;
    const serializedBytes = compacted !== undefined ? Buffer.byteLength(JSON.stringify(compacted), "utf8") : 0;
    if (compacted !== undefined && (tools.length === 0 || schemaBytes + serializedBytes <= maxSchemaBytes)) {
      schemaBytes += serializedBytes;
      tools.push({ name: item.name, description: desc, inputSchema: compacted });
    } else if (compacted !== undefined) {
      truncatedSchemas += 1;
      tools.push({ name: item.name, description: desc, schemaOmitted: true });
    } else {
      tools.push({ name: item.name, description: desc });
    }
  }
  return { tools, truncatedSchemas };
}

interface DiskCatalogFile {
  readonly version: 1;
  readonly fetchedAt: number;
  readonly tools: ReadonlyArray<{ readonly name: string; readonly description: string; readonly inputSchema: unknown }>;
}

/** Keyed on server name + transport command/args/url + env/header names (never secret values). */
function mcpServerCatalogCacheKey(server: McpServerRecord): string {
  const sig =
    server.transport.type === "stdio"
      ? {
          name: server.name,
          type: "stdio",
          command: server.transport.command,
          args: server.transport.args,
          envKeys: Object.keys(server.transport.env ?? {}).sort(),
        }
      : {
          name: server.name,
          type: "http",
          url: server.transport.url,
          headerKeys: Object.keys(server.transport.headers ?? {}).sort(),
        };
  return NodeCrypto.createHash("sha256").update(JSON.stringify(sig)).digest("hex").slice(0, 32);
}

export function readCachedMcpTools(
  cacheDir: string,
  server: McpServerRecord,
  nowMs = Date.now(),
): { readonly tools: ReadonlyArray<SearchableTool>; readonly fetchedAt: number; readonly isStale: boolean } | null {
  const file = NodePath.join(cacheDir, "mcp-catalogs", `${mcpServerCatalogCacheKey(server)}.json`);
  try {
    const raw = JSON.parse(NodeFS.readFileSync(file, "utf8")) as Partial<DiskCatalogFile>;
    if (raw.version !== 1 || typeof raw.fetchedAt !== "number" || !Array.isArray(raw.tools)) return null;
    const age = nowMs - raw.fetchedAt;
    if (!Number.isFinite(age) || age < 0 || age > MCP_CATALOG_STALE_MS) return null;
    const tools: Array<SearchableTool> = raw.tools
      .filter((t): t is { name: string; description: string; inputSchema: unknown } => typeof t?.name === "string")
      .map((t) => ({
        name: t.name,
        description: typeof t.description === "string" ? t.description : "",
        inputSchema: compactAdvertisedJsonSchema(t.inputSchema ?? {}),
      }));
    return { tools, fetchedAt: raw.fetchedAt, isStale: age >= MCP_CATALOG_FRESH_MS };
  } catch {
    return null;
  }
}

export function writeCachedMcpTools(
  cacheDir: string,
  server: McpServerRecord,
  tools: ReadonlyArray<SearchableTool>,
  nowMs = Date.now(),
): void {
  const dir = NodePath.join(cacheDir, "mcp-catalogs");
  try {
    NodeFS.mkdirSync(dir, { recursive: true, mode: 0o700 });
    try {
      NodeFS.chmodSync(dir, 0o700);
    } catch {}
    const file = NodePath.join(dir, `${mcpServerCatalogCacheKey(server)}.json`);
    const payload: DiskCatalogFile = {
      version: 1,
      fetchedAt: nowMs,
      tools: tools.map((t) => ({
        name: t.name,
        description: t.description,
        inputSchema: compactAdvertisedJsonSchema(t.inputSchema ?? {}),
      })),
    };
    writeFileAtomic(file, JSON.stringify(payload), 0o600);
  } catch {}
}

export const MAX_MCP_TOOL_CALL_RESULT_BYTES = 32_768;

/**
 * Caps large text payloads returned by deferred MCP `tool_call` invocations so a verbose server
 * cannot flood the model's context window. When `overflowDir` is supplied, the full text is
 * persisted to a private temp file and referenced in the truncation note.
 */
export function truncateMcpToolCallResult(
  result: unknown,
  maxBytes = MAX_MCP_TOOL_CALL_RESULT_BYTES,
  overflowDir?: string,
): unknown {
  if (!result || typeof result !== "object" || Array.isArray(result)) return result;
  const rec = result as Record<string, unknown>;
  if (!Array.isArray(rec.content)) return result;

  let remaining = maxBytes;
  let truncatedAny = false;
  const nextContent = rec.content.map((item, idx) => {
    if (!item || typeof item !== "object" || Array.isArray(item)) return item;
    const block = item as Record<string, unknown>;
    if (block.type !== "text" || typeof block.text !== "string") return item;
    const byteLen = Buffer.byteLength(block.text, "utf8");
    if (byteLen <= remaining) {
      remaining -= byteLen;
      return item;
    }
    truncatedAny = true;
    let overflowHint = "";
    if (overflowDir) {
      try {
        NodeFS.mkdirSync(overflowDir, { recursive: true, mode: 0o700 });
        const outPath = NodePath.join(
          overflowDir,
          `mcp-result-${process.pid}-${Date.now()}-${idx}-${NodeCrypto.randomBytes(4).toString("hex")}.txt`,
        );
        NodeFS.writeFileSync(outPath, block.text, { encoding: "utf8", mode: 0o600 });
        overflowHint = ` Full output (${byteLen} bytes) saved to: ${outPath}`;
      } catch {}
    }
    const keptBudget = Math.max(256, remaining);
    const sliced = Buffer.from(block.text, "utf8").subarray(0, keptBudget).toString("utf8");
    remaining = 0;
    return {
      ...block,
      text: `${sliced}\n\n[MCP tool output truncated to stay within ${maxBytes} B budget (${byteLen} B total).${overflowHint}]`,
    };
  });

  if (!truncatedAny) return result;
  // The same again as JSON, which would bring back what was cut.
  const { structuredContent: _structured, ...rest } = rec;
  return { ...rest, content: nextContent };
}

export interface TuiSkillsConfigFile {
  disabledGlobal?: string[];
  disabledByProject?: Record<string, string[]>;
}

const skillsConfigCache = new Map<
  string,
  { readonly mtimeMs: number; readonly size: number; readonly ino: number; readonly config: TuiSkillsConfigFile }
>();

function readTuiSkillsConfig(configDir: string): TuiSkillsConfigFile {
  const file = NodePath.join(configDir, "skills.json");
  try {
    const st = NodeFS.statSync(file);
    const cached = skillsConfigCache.get(file);
    if (cached && cached.mtimeMs === st.mtimeMs && cached.size === st.size && cached.ino === st.ino) {
      return cached.config;
    }
    const parsed = JSON.parse(NodeFS.readFileSync(file, "utf8")) as TuiSkillsConfigFile;
    const cfg = parsed && typeof parsed === "object" ? parsed : {};
    setBoundedMap(skillsConfigCache, file, { mtimeMs: st.mtimeMs, size: st.size, ino: st.ino, config: cfg }, 16);
    return cfg;
  } catch {
    skillsConfigCache.delete(file);
    return {};
  }
}

export function resolveDisabledSkillSets(
  configDir: string,
  cwd: string,
): {
  readonly globalSet: ReadonlySet<string>;
  readonly projectSet: ReadonlySet<string>;
  readonly all: ReadonlyArray<string>;
} {
  const cfg = readTuiSkillsConfig(configDir);
  const globalSet = new Set<string>();
  const projectSet = new Set<string>();
  const combined = new Set<string>();
  for (const name of cfg.disabledGlobal ?? []) {
    if (typeof name === "string" && name.trim()) {
      const t = name.trim();
      globalSet.add(t);
      combined.add(t);
    }
  }
  const projectKey = NodePath.resolve(cwd);
  for (const name of cfg.disabledByProject?.[projectKey] ?? cfg.disabledByProject?.[cwd] ?? []) {
    if (typeof name === "string" && name.trim()) {
      const t = name.trim();
      projectSet.add(t);
      combined.add(t);
    }
  }
  return { globalSet, projectSet, all: Array.from(combined).sort() };
}

export function resolveDisabledSkills(configDir: string, cwd: string): ReadonlyArray<string> {
  return resolveDisabledSkillSets(configDir, cwd).all;
}

export function toggleTuiDisabledSkill(
  configDir: string,
  name: string,
  scope: "global" | "project",
  cwd: string,
  enabled?: boolean,
): { readonly disabled: boolean; readonly scope: "global" | "project" | null; readonly disabledSkills: ReadonlyArray<string> } {
  const trimmed = name.trim();
  if (!trimmed) {
    return { disabled: false, scope: null, disabledSkills: resolveDisabledSkills(configDir, cwd) };
  }
  const file = NodePath.join(configDir, "skills.json");
  NodeFS.mkdirSync(configDir, { recursive: true, mode: 0o700 });
  try {
    NodeFS.chmodSync(configDir, 0o700);
  } catch {}
  const current = readJsonObjectForUpdate<TuiSkillsConfigFile>(file);
  const globalSet = new Set((current.disabledGlobal ?? []).filter((s) => typeof s === "string" && s.trim()));
  const byProj: Record<string, string[]> = { ...(current.disabledByProject ?? {}) };
  const projectKey = NodePath.resolve(cwd);
  const projSet = new Set((byProj[projectKey] ?? byProj[cwd] ?? []).filter((s) => typeof s === "string" && s.trim()));

  const currentlyDisabled = globalSet.has(trimmed) || projSet.has(trimmed);
  const nextDisabled = enabled !== undefined ? !enabled : !currentlyDisabled;

  if (!nextDisabled) {
    // Re-enabling clears both global and project disable entries so the toggle always works intuitively.
    globalSet.delete(trimmed);
    projSet.delete(trimmed);
  } else if (scope === "project") {
    projSet.add(trimmed);
  } else {
    globalSet.add(trimmed);
  }

  if (projSet.size > 0) {
    byProj[projectKey] = Array.from(projSet).sort();
  } else {
    delete byProj[projectKey];
    if (projectKey !== cwd) delete byProj[cwd];
  }

  const next: TuiSkillsConfigFile = {
    disabledGlobal: Array.from(globalSet).sort(),
    disabledByProject: byProj,
  };
  writeFileAtomic(file, JSON.stringify({ ...current, ...next }, null, 2), 0o600);
  skillsConfigCache.delete(file);
  const disabledSkills = resolveDisabledSkills(configDir, cwd);
  const effScope = globalSet.has(trimmed) ? "global" : projSet.has(trimmed) ? "project" : null;
  return { disabled: effScope !== null, scope: effScope, disabledSkills };
}

/** A cold `npx`/`uvx` server downloads itself on first start. */
const MCP_START_TIMEOUT_MS = 60_000;
/** Tools may legitimately run for minutes; the harness applies its own, usually shorter, limit. */
const MCP_TOOL_CALL_TIMEOUT_MS = 10 * 60_000;

/** What a server gets to end by itself before it is killed. */
const MCP_STOP_GRACE_MS = 3_000;

class McpHttpSessionExpiredError extends Error {}

/** Lazy stdio/HTTP JSON-RPC proxy client: connects only on first search/call and reaps idle stdio children. */
export class LazyMcpClient {
  readonly #server: McpServerRecord;
  readonly #idleTimeoutMs: number;
  readonly #startTimeoutMs: number;
  readonly cwd: string | undefined;
  #proc: ChildProcessByStdio<Writable, Readable, null> | null = null;
  #nextId = 1;
  #pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: Error) => void }>();
  #buffer = "";
  #initialized = false;
  #startingPromise: Promise<void> | null = null;
  #idleTimer: ReturnType<typeof setTimeout> | null = null;
  #httpSessionId: string | null = null;
  #httpInitialized = false;
  #httpEpoch = 0;

  constructor(server: McpServerRecord, opts: { cwd?: string; idleTimeoutMs?: number; startTimeoutMs?: number } = {}) {
    this.#server = server;
    this.cwd = opts.cwd;
    this.#idleTimeoutMs = opts.idleTimeoutMs ?? DEFAULT_LAZY_MCP_IDLE_MS;
    this.#startTimeoutMs = opts.startTimeoutMs ?? MCP_START_TIMEOUT_MS;
  }

  get server(): McpServerRecord {
    return this.#server;
  }

  #bumpIdleTimer(): void {
    if (this.#idleTimer) {
      clearTimeout(this.#idleTimer);
      this.#idleTimer = null;
    }
    if (this.#server.transport.type !== "stdio" || this.#idleTimeoutMs <= 0) return;
    this.#idleTimer = setTimeout(() => {
      this.#idleTimer = null;
      if (this.#pending.size === 0) {
        this.dispose();
      } else {
        this.#bumpIdleTimer();
      }
    }, this.#idleTimeoutMs);
    this.#idleTimer.unref();
  }

  #failPending(err: Error): void {
    for (const p of this.#pending.values()) {
      p.reject(err);
    }
    this.#pending.clear();
  }

  #ensureStarted(): Promise<void> {
    if (this.#server.transport.type === "http") {
      return this.#ensureHttpInitialized();
    }
    if (this.#initialized && this.#proc && !this.#proc.killed) {
      this.#bumpIdleTimer();
      return Promise.resolve();
    }
    if (this.#startingPromise) {
      return this.#startingPromise;
    }
    const start = this.#startInternal().finally(() => {
      if (this.#startingPromise === start) {
        this.#startingPromise = null;
      }
    });
    this.#startingPromise = start;
    return start;
  }

  async #httpRpc(method: string, params?: unknown, timeoutMs = 15_000, isNotification = false): Promise<unknown> {
    if (this.#server.transport.type !== "http") {
      throw new Error(`Not an HTTP MCP server: ${this.#server.name}`);
    }
    const tr = this.#server.transport;
    const id = isNotification ? undefined : this.#nextId++;
    const body = JSON.stringify(
      isNotification
        ? { jsonrpc: "2.0", method, ...(params !== undefined ? { params } : {}) }
        : { jsonrpc: "2.0", id, method, ...(params !== undefined ? { params } : {}) },
    );
    const headers: Record<string, string> = {
      ...(tr.headers ?? {}),
      "Content-Type": "application/json",
      Accept: "application/json, text/event-stream",
    };
    if (this.#httpSessionId) {
      headers["mcp-session-id"] = this.#httpSessionId;
    }
    const epoch = this.#httpEpoch;
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), timeoutMs);
    timer.unref();
    try {
      const resp = await fetch(tr.url, { method: "POST", headers, body, signal: ctrl.signal });
      const sid = resp.headers.get("mcp-session-id");
      if (sid && this.#httpEpoch === epoch) this.#httpSessionId = sid;
      if (isNotification) return undefined;
      if (!resp.ok) {
        const text = await resp.text().catch(() => "");
        if (resp.status === 404 && headers["mcp-session-id"]) {
          throw new McpHttpSessionExpiredError(`HTTP MCP ${this.#server.name} no longer knows this session`);
        }
        throw new Error(`HTTP MCP ${this.#server.name} ${method} failed (${resp.status}): ${text.slice(0, 200)}`);
      }
      const ctype = (resp.headers.get("content-type") ?? "").toLowerCase();
      const rawText = await resp.text();
      if (!rawText.trim()) return undefined;
      let msg: { result?: unknown; error?: { code?: number; message?: string } } | null = null;
      if (ctype.includes("text/event-stream")) {
        for (const line of rawText.split(/\r?\n/u)) {
          if (!line.startsWith("data:")) continue;
          const data = line.slice(5).trim();
          if (!data || data === "[DONE]") continue;
          try {
            const parsed = JSON.parse(data) as { id?: unknown; result?: unknown; error?: { code?: number; message?: string } };
            if (parsed.id === id || parsed.result !== undefined || parsed.error !== undefined) {
              msg = parsed;
            }
          } catch {}
        }
      } else {
        msg = JSON.parse(rawText) as { result?: unknown; error?: { code?: number; message?: string } };
      }
      if (msg?.error) {
        const err = new Error(msg.error.message ?? "MCP error") as Error & { code?: number };
        if (typeof msg.error.code === "number") err.code = msg.error.code;
        throw err;
      }
      return msg?.result;
    } finally {
      clearTimeout(timer);
    }
  }

  async #ensureHttpInitialized(): Promise<void> {
    if (this.#httpInitialized) return;
    if (this.#startingPromise) return this.#startingPromise;
    const epoch = this.#httpEpoch;
    const init = (async () => {
      await this.#httpRpc(
        "initialize",
        { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "eixo", version: "0.1.0" } },
        this.#startTimeoutMs,
      );
      if (this.#httpEpoch !== epoch) throw new Error(`MCP server ${this.#server.name} stopped`);
      await this.#httpRpc("notifications/initialized", undefined, 5_000, true).catch(() => {});
      if (this.#httpEpoch !== epoch) throw new Error(`MCP server ${this.#server.name} stopped`);
      this.#httpInitialized = true;
    })().finally(() => {
      if (this.#startingPromise === init) this.#startingPromise = null;
    });
    this.#startingPromise = init;
    return init;
  }

  async #startInternal(): Promise<void> {
    if (this.#server.transport.type !== "stdio") {
      throw new Error(`HTTP MCP proxy not started via stdio for ${this.#server.name}`);
    }
    const tr = this.#server.transport;
    const proc = spawn(tr.command, [...tr.args], {
      ...(this.cwd ? { cwd: this.cwd } : {}),
      env: { ...process.env, ...(tr.env ?? {}) },
      stdio: ["pipe", "pipe", "ignore"],
    });
    this.#proc = proc;
    this.#buffer = "";
    // Handlers of a replaced or disposed child must not touch the current one's state.
    const onGone = (reason: string) => {
      if (this.#proc !== proc) return;
      this.#proc = null;
      this.#initialized = false;
      this.#failPending(new Error(`MCP server ${this.#server.name} ${reason}`));
    };
    proc.on("error", (err) => onGone(`failed: ${err.message}`));
    proc.once("exit", () => onGone("exited"));
    // A child that exits before reading raises EPIPE here; "exit" already reports it.
    proc.stdin.on("error", () => {});
    proc.stdout.setEncoding("utf8");
    proc.stdout.on("data", (chunk: string) => {
      if (this.#proc !== proc) return;
      this.#buffer += chunk;
      if (Buffer.byteLength(this.#buffer, "utf8") > MAX_MCP_BUFFER_BYTES) {
        this.dispose(`MCP server ${this.#server.name} buffer exceeded ${MAX_MCP_BUFFER_BYTES} bytes`);
        return;
      }
      let nl = this.#buffer.indexOf("\n");
      while (nl !== -1) {
        const line = this.#buffer.slice(0, nl).trim();
        this.#buffer = this.#buffer.slice(nl + 1);
        if (line) {
          try {
            const msg = JSON.parse(line) as {
              id?: number;
              method?: string;
              result?: unknown;
              error?: { code?: number; message?: string };
            };
            // A message with `method` is the server's own request, whose id may collide with ours.
            if (typeof msg.id === "number" && msg.method === undefined) {
              const p = this.#pending.get(msg.id);
              if (p) {
                this.#pending.delete(msg.id);
                if (msg.error) {
                  const err = new Error(msg.error.message ?? "MCP error") as Error & { code?: number };
                  if (typeof msg.error.code === "number") err.code = msg.error.code;
                  p.reject(err);
                } else {
                  p.resolve(msg.result);
                }
              }
            }
          } catch {}
        }
        nl = this.#buffer.indexOf("\n");
      }
    });
    try {
      await this.request(
        "initialize",
        { protocolVersion: "2024-11-05", capabilities: {}, clientInfo: { name: "eixo", version: "0.1.0" } },
        this.#startTimeoutMs,
      );
    } catch (err) {
      // Otherwise every retry would leave another half-started child behind.
      if (this.#proc === proc) this.dispose();
      throw err;
    }
    if (this.#proc !== proc || proc.killed) {
      throw new Error(`MCP server ${this.#server.name} exited during initialization`);
    }
    proc.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" })}\n`);
    this.#initialized = true;
    this.#bumpIdleTimer();
  }

  request(method: string, params?: unknown, timeoutMs = 10_000): Promise<unknown> {
    if (this.#server.transport.type === "http") {
      return this.#httpRpc(method, params, timeoutMs);
    }
    return new Promise((resolve, reject) => {
      if (!this.#proc || this.#proc.killed) {
        reject(new Error("MCP server not running"));
        return;
      }
      this.#bumpIdleTimer();
      const id = this.#nextId++;
      const timer = setTimeout(() => {
        if (this.#pending.delete(id)) {
          reject(new Error(`MCP request ${method} timed out after ${timeoutMs}ms`));
        }
      }, timeoutMs);
      timer.unref();
      this.#pending.set(id, {
        resolve: (v) => {
          clearTimeout(timer);
          this.#bumpIdleTimer();
          resolve(v);
        },
        reject: (e) => {
          clearTimeout(timer);
          this.#bumpIdleTimer();
          reject(e);
        },
      });
      this.#proc.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
    });
  }

  /** Runs a request on a started server, re-initializing once if an HTTP server forgot our session. */
  async #startedRequest(method: string, params: unknown, timeoutMs?: number): Promise<unknown> {
    await this.#ensureStarted();
    const usedSessionId = this.#httpSessionId;
    try {
      return await this.request(method, params, timeoutMs);
    } catch (err) {
      if (!(err instanceof McpHttpSessionExpiredError)) throw err;
      // Only invalidate if another concurrent caller has not already re-initialized a new session.
      if (this.#httpSessionId === usedSessionId) {
        this.#httpInitialized = false;
        this.#httpSessionId = null;
      }
      await this.#ensureStarted();
      return this.request(method, params, timeoutMs);
    }
  }

  async listTools(): Promise<ReadonlyArray<SearchableTool>> {
    const res = (await this.#startedRequest("tools/list", {})) as {
      tools?: Array<{ name: string; description?: string; inputSchema?: unknown }>;
    };
    return (res?.tools ?? []).map((t) => ({
      name: `${this.#server.name}.${t.name}`,
      description: t.description ?? "",
      inputSchema: compactAdvertisedJsonSchema(t.inputSchema ?? {}),
    }));
  }

  async callTool(name: string, args: unknown): Promise<unknown> {
    const bare = name.startsWith(`${this.#server.name}.`)
      ? name.slice(this.#server.name.length + 1)
      : name;
    return this.#startedRequest("tools/call", { name: bare, arguments: args ?? {} }, MCP_TOOL_CALL_TIMEOUT_MS);
  }

  dispose(reason = `MCP server ${this.#server.name} stopped`): void {
    const proc = this.#proc;
    if (proc && !proc.killed) {
      proc.stdin.end();
      proc.kill("SIGTERM");
      const timer = setTimeout(() => proc.kill("SIGKILL"), MCP_STOP_GRACE_MS);
      timer.unref();
      proc.once("exit", () => clearTimeout(timer));
    }
    this.#proc = null;
    this.#buffer = "";
    this.#failPending(new Error(reason));
    // Failing a request re-arms the idle timer.
    if (this.#idleTimer) clearTimeout(this.#idleTimer);
    this.#idleTimer = null;
    this.#initialized = false;
    this.#httpInitialized = false;
    this.#httpSessionId = null;
    this.#httpEpoch += 1;
  }
}
