import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import { initializeGT } from "gt-i18n";
import type { OrchestrationV2TurnItem } from "@t3tools/contracts";
import {
  contextCompactionLabel,
  liveThoughtLine,
  providerErrorPresentation,
  workEntryViewedImagePath,
  type WorkLogPresentationEntry,
} from "@t3tools/client-runtime/work-log/presentation";
import { setBoundedMap } from "./boundedMap.ts";
import {
  selectRetainedTurnFoldAssistantIds,
  turnItemFoldReplyEntry,
  type TurnFoldReplyEntry,
} from "@t3tools/shared/turnFoldReplies";

// `@t3tools/client-runtime` helpers (e.g. `contextCompactionLabel`, `providerErrorPresentation`)
// call `gt-i18n`'s `mSource`, which throws until `initializeGT` has run once per process.
try {
  await initializeGT({ defaultLocale: "en" });
} catch {}

export interface NormalizedToolSummary {
  readonly id: string;
  readonly itemType: string;
  readonly status: string;
  readonly label: string;
  readonly actionKind: string;
  readonly filePath: string | null;
  readonly command: string | null;
  readonly exitCode: number | null;
  readonly viewedImagePath: string | null;
  readonly hasDetail: boolean;
  readonly detailPreview: string | null;
  /** A command that ended badly, also when its exit code is unknown or hidden by a pipe. Only set if true. */
  readonly looksFailed?: true;
}

const FAILURE_RE =
  /Traceback \(most recent call last\)|panicked at |AssertionError|\bFAIL(?:ED)?\b|\berror(?:\[\w+\])?: |\b[1-9]\d* (?:failed|failing|failures?|errors?)\b/u;
const FAILURE_TAIL_CHARS = 16_384;

function commandLooksFailed(item: OrchestrationV2TurnItem & { type: "command_execution" }, actionKind: string): boolean {
  if (item.status === "failed" || (item.exitCode ?? 0) !== 0) return true;
  // What a file or a search shows says nothing about the command.
  if (item.status !== "completed" || actionKind !== "command" || !item.output) return false;
  return FAILURE_RE.test(item.output.slice(-FAILURE_TAIL_CHARS));
}

const MAX_THOUGHT_SUMMARY_CHARS = 160;

/** The start of a text for a row: ends after a word if there is one near the end, and says that there is more. */
export function clipText(text: string, max: number): string {
  if (text.length <= max) return text;
  const start = text.slice(0, max - 1).replace(/[\ud800-\udbff]$/u, "");
  const space = text[start.length] === " " ? start.length : start.lastIndexOf(" ");
  return `${(space > max / 2 ? start.slice(0, space) : start).trimEnd()}…`;
}

export function thoughtSummaryLine(text: string): string {
  const trimmed = text.trim();
  if (!trimmed) return "";
  try {
    const line = liveThoughtLine(trimmed);
    if (line) {
      return clipText(line, MAX_THOUGHT_SUMMARY_CHARS);
    }
  } catch {}
  const first = trimmed.split(/\r?\n/u).find((l) => l.trim().length > 0) ?? trimmed;
  return clipText(first, 120);
}

function toWorkEntry(item: OrchestrationV2TurnItem): WorkLogPresentationEntry {
  const createdAt = "createdAt" in item && typeof item.createdAt === "string"
    ? item.createdAt
    : new Date().toISOString();
  const base: WorkLogPresentationEntry = {
    id: item.id,
    createdAt,
    label: item.type,
    tone: item.type === "reasoning" ? "thinking" : item.type === "error" ? "error" : "tool",
  };
  if (item.type === "command_execution") {
    return {
      ...base,
      command: item.input,
      rawCommand: item.input,
      status: item.status,
      ...(item.output ? { detail: item.output } : {}),
    } as WorkLogPresentationEntry;
  }
  if (item.type === "file_change") {
    return {
      ...base,
      label: item.fileName,
      filePath: item.fileName,
      status: item.status,
    } as WorkLogPresentationEntry;
  }
  if (item.type === "dynamic_tool") {
    return {
      ...base,
      label: item.toolName ?? "tool",
      toolName: item.toolName ?? "tool",
      status: item.status,
    } as WorkLogPresentationEntry;
  }
  return {
    ...base,
    status: "status" in item ? String(item.status) : "completed",
  } as WorkLogPresentationEntry;
}

function extractDynamicToolPath(input: unknown): string | null {
  if (!input || typeof input !== "object" || Array.isArray(input)) return null;
  const rec = input as Record<string, unknown>;
  for (const key of [
    "file_path",
    "filePath",
    "path",
    "Path",
    "File",
    "AbsolutePath",
    "TargetFile",
    "DirectoryPath",
    "SearchPath",
    "SearchDirectory",
  ]) {
    const val = rec[key];
    if (typeof val === "string" && val.trim().length > 0) {
      return val.trim();
    }
  }
  return null;
}

function classifyDynamicToolKind(rawName: string): string {
  const full = rawName.trim().toLowerCase();
  const base = (full.split(/[./:]/u).at(-1) ?? full).split("__").at(-1) ?? full;
  if (
    /^(read|read_file|readfile|view_file|viewfile|view_file_outline|view_code_item|list_dir|listdir|ls|cat|open_file|openfile|get_file|getfile|read_resource|list_resources)$/.test(
      base,
    ) ||
    /(^|_)(read|read_file|view_file)$/.test(base)
  ) {
    return "read";
  }
  if (
    /^(write|write_file|writefile|write_to_file|edit|edit_file|editfile|multiedit|multi_edit|replace_file_content|multi_replace_file_content|patch|apply_patch|str_replace|create_file|createfile|notebook_edit|notebookedit)$/.test(
      base,
    )
  ) {
    return "edit";
  }
  if (/^(delete|delete_file|deletefile|remove_file|removefile|rm)$/.test(base)) {
    return "delete";
  }
  if (
    /^(grep|grep_search|grepsearch|ripgrep|rg|find|find_by_name|glob|search|codebase_search)$/.test(
      base,
    )
  ) {
    return "search";
  }
  if (
    /^(web|web_search|websearch|search_web|fetch|web_fetch|webfetch|read_url|read_url_content|browse|open_url)$/.test(
      base,
    )
  ) {
    return "web";
  }
  if (/^(bash|shell|run_command|exec|terminal)$/.test(base)) {
    return "command";
  }
  return "tool";
}

function hasShellSubstitution(cmd: string): boolean {
  let quote: "'" | '"' | null = null;
  for (let i = 0; i < cmd.length; i += 1) {
    const ch = cmd[i]!;
    if (quote === "'") {
      if (ch === "'") quote = null;
      continue;
    }
    if (ch === "\\" && i + 1 < cmd.length) {
      i += 1;
      continue;
    }
    if (quote === '"') {
      if (ch === '"') {
        quote = null;
      } else if (ch === "`" || (ch === "$" && cmd[i + 1] === "(")) {
        return true;
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
    } else if (
      ch === "`" ||
      (ch === "$" && cmd[i + 1] === "(") ||
      ((ch === "<" || ch === ">") && cmd[i + 1] === "(")
    ) {
      return true;
    }
  }
  return false;
}

function stripQuotedSegments(cmd: string): string {
  return cmd.replace(/'[^']*'|"(?:\\.|[^"\\])*"/gu, '""');
}

function classifyCommandActionKind(rawCmd: string): string {
  const cmd = rawCmd.trim();
  if (!cmd) return "command";
  // Command and process substitutions execute shell code; only single quotes make them literal.
  if (hasShellSubstitution(cmd)) return "command";
  const unquoted = stripQuotedSegments(cmd).replace(/\b2>(?:\/dev\/null|&1)(?=\s|$)/gu, "").trim();
  // Any compound command, pipe, or redirect (except the safe stderr ones above) stays "command".
  if (/[;&|>\n]/u.test(unquoted)) return "command";
  // Skip leading env assignments (FOO=bar ...).
  const tokens = unquoted.split(/\s+/u);
  let i = 0;
  while (i < tokens.length && /^[A-Za-z_][A-Za-z0-9_]*=/.test(tokens[i]!)) {
    i += 1;
  }
  const first = (tokens[i] ?? "").split("/").at(-1)?.toLowerCase() ?? "";
  const rest = tokens.slice(i + 1);
  const second = (rest[0] ?? "").toLowerCase();
  if (first === "sed") {
    const hasInPlace = rest.some(
      (tok) => tok === "--in-place" || tok.startsWith("--in-place=") || /^-[a-zA-Z]*i/.test(tok),
    );
    const hasPrintFlag = rest.some((tok) => tok === "--quiet" || /^-[a-zA-Z]*n/.test(tok));
    return !hasInPlace && hasPrintFlag ? "read" : "command";
  }
  if (first === "find") {
    const mutating = rest.some((tok) =>
      ["-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls"].includes(
        tok.toLowerCase(),
      ),
    );
    return mutating ? "command" : "search";
  }
  if (first === "fd") {
    const mutating = rest.some(
      (tok) => tok === "-x" || tok === "-X" || tok === "--exec" || tok === "--exec-batch",
    );
    return mutating ? "command" : "search";
  }
  if (
    ["cat", "head", "tail", "nl", "bat", "ls", "tree", "stat", "wc", "file", "readlink", "pwd"].includes(
      first,
    )
  ) {
    return "read";
  }
  if (["rg", "grep", "ag"].includes(first) || (first === "git" && second === "grep")) {
    return "search";
  }
  return "command";
}

export function normalizeToolSummary(item: OrchestrationV2TurnItem): NormalizedToolSummary {
  let label = item.type.replaceAll("_", " ");
  let actionKind = "tool";
  let filePath: string | null = null;
  let command: string | null = null;
  let exitCode: number | null = null;
  let detailPreview: string | null = null;
  let hasDetail = false;

  if (item.type === "command_execution") {
    command = item.input;
    label = item.input.length > 72 ? `${item.input.slice(0, 69)}...` : item.input;
    actionKind = classifyCommandActionKind(item.input);
    exitCode = item.exitCode ?? null;
    hasDetail = Boolean(item.output && item.output.length > 0);
    if (item.output) {
      const trimmedEnd = item.output.trimEnd();
      const lastNl = trimmedEnd.lastIndexOf("\n");
      const lastLine = lastNl >= 0 ? trimmedEnd.slice(lastNl + 1) : trimmedEnd;
      detailPreview = lastLine.replace(/\r$/u, "").slice(0, 120);
    }
  } else if (item.type === "file_change") {
    filePath = item.fileName;
    const op = item.operation === "delete" ? "Deleted" : item.operation === "create" ? "Created" : "Edited";
    label = `${op} ${item.fileName}`;
    actionKind = item.operation === "delete" ? "delete" : "edit";
    hasDetail = Boolean(item.diffStr || item.oldStr || item.newStr);
  } else if (item.type === "file_search") {
    label = item.pattern ? `Search ${item.pattern}` : "Search files";
    actionKind = "search";
  } else if (item.type === "web_search") {
    const q = item.patterns?.join(", ");
    label = q ? `Web: ${q}` : "Web search";
    actionKind = "web";
  } else if (item.type === "dynamic_tool") {
    const rawName = (item.toolName ?? "tool").trim() || "tool";
    filePath = extractDynamicToolPath(item.input);
    actionKind = classifyDynamicToolKind(rawName);
    label = filePath ? `${rawName} ${NodePath.basename(filePath)}` : rawName;
    hasDetail = Boolean(item.output !== undefined || item.input !== undefined);
  } else if (item.type === "compaction") {
    try {
      label = contextCompactionLabel(item);
    } catch {
      label = item.status === "failed" ? "Context compaction failed" : item.status === "completed" ? "Context compacted" : "Compacting context";
    }
    actionKind = "compaction";
  } else if (item.type === "error") {
    try {
      const presented = providerErrorPresentation(item);
      label = presented.label;
      detailPreview = presented.detail;
    } catch {
      label = "Provider error";
      detailPreview = item.failure?.message ?? null;
    }
    actionKind = "error";
  }

  let viewedImagePath: string | null = null;
  if (
    filePath &&
    actionKind !== "delete" &&
    actionKind !== "edit" &&
    /\.(png|jpe?g|webp|gif|svg|bmp)$/i.test(filePath)
  ) {
    viewedImagePath = filePath;
  } else if (item.type === "command_execution" && command && /\.(png|jpe?g|webp|gif|svg|bmp)\b/i.test(command)) {
    try {
      viewedImagePath = workEntryViewedImagePath(toWorkEntry(item));
    } catch {}
  }

  return {
    id: item.id,
    itemType: item.type,
    status: "status" in item ? String(item.status) : "completed",
    label,
    actionKind,
    filePath,
    command,
    exitCode,
    viewedImagePath,
    hasDetail,
    detailPreview,
    ...(item.type === "command_execution" && commandLooksFailed(item, actionKind) ? { looksFailed: true as const } : {}),
  };
}

export function actionKindToGroupBucket(kind: string): string {
  return kind === "read"
    ? "Read"
    : kind === "edit"
      ? "Edited"
      : kind === "delete"
        ? "Deleted"
        : kind === "command"
          ? "Ran"
          : kind === "search"
            ? "Searched"
            : kind === "web"
              ? "Web"
              : "Tool";
}

export function formatToolBucketCounts(buckets: ReadonlyMap<string, number>): string {
  if (buckets.size === 0) return "";
  const parts: Array<string> = [];
  for (const [k, v] of buckets.entries()) {
    if (v > 0) parts.push(`${k} ${v}`);
  }
  return parts.join(" · ");
}

export function computeRetainedAssistantIds(entries: ReadonlyArray<TurnFoldReplyEntry>): ReadonlyArray<string> {
  if (entries.length === 0) return [];
  try {
    return Array.from(selectRetainedTurnFoldAssistantIds(entries));
  } catch {
    return [];
  }
}

export function toTurnFoldEntry(item: OrchestrationV2TurnItem): TurnFoldReplyEntry {
  if (item.type === "assistant_message") {
    return {
      kind: "assistant",
      id: item.id,
      text: item.text ?? "",
      ...(item.phase ? { phase: item.phase } : {}),
      ...(item.delivery ? { delivery: item.delivery } : {}),
    };
  }
  return turnItemFoldReplyEntry(item);
}

const IGNORED_DIRS = new Set([
  ".git",
  "node_modules",
  "target",
  "dist",
  "build",
  ".next",
  ".cache",
  "__pycache__",
  ".venv",
]);

const WORKSPACE_FILES_CACHE_TTL_MS = 5_000;
const WORKSPACE_FILES_CACHE_MAX_CWDS = 8;
interface CachedWorkspaceWalk {
  readonly fetchedAt: number;
  readonly entries: ReadonlyArray<{ readonly rel: string; readonly lowerRel: string; readonly lowerBase: string }>;
}
const workspaceFilesCache = new Map<string, CachedWorkspaceWalk>();

const WORKSPACE_WALK_MAX_ENTRIES = 20_000;
/** Entries read from one directory before the rest of the tree gets its turn. */
const WORKSPACE_WALK_DIR_BATCH = 1_000;

/**
 * Breadth-first walk with a total budget. The tail of a huge directory (datasets, fixtures) waits
 * until everything else was listed, so it can never hide the rest of the project.
 */
function walkWorkspaceFilesUncached(cwd: string): CachedWorkspaceWalk["entries"] {
  const all: Array<CachedWorkspaceWalk["entries"][number]> = [];
  const queue: Array<{ dir: string; rel: string }> = [{ dir: cwd, rel: "" }];
  const tails: Array<{ dir: string; rel: string; entries: Array<NodeFS.Dirent> }> = [];
  let budget = WORKSPACE_WALK_MAX_ENTRIES;

  const list = (dir: string, relPrefix: string, entries: ReadonlyArray<NodeFS.Dirent>) => {
    for (const ent of entries) {
      if (budget <= 0) return;
      budget -= 1;
      if (IGNORED_DIRS.has(ent.name)) continue;
      const rel = relPrefix ? `${relPrefix}/${ent.name}` : ent.name;
      if (ent.isDirectory()) {
        if (!ent.name.startsWith(".")) queue.push({ dir: NodePath.join(dir, ent.name), rel });
      } else if (ent.isFile()) {
        all.push({ rel, lowerRel: rel.toLowerCase(), lowerBase: ent.name.toLowerCase() });
      }
    }
  };

  let qHead = 0;
  let tHead = 0;
  while (budget > 0) {
    if (qHead < queue.length) {
      const next = queue[qHead++]!;
      let entries: Array<NodeFS.Dirent>;
      try {
        entries = NodeFS.readdirSync(next.dir, { withFileTypes: true });
      } catch {
        continue;
      }
      if (entries.length > WORKSPACE_WALK_DIR_BATCH) {
        const overflow = entries.slice(WORKSPACE_WALK_DIR_BATCH, WORKSPACE_WALK_DIR_BATCH + budget);
        if (overflow.length > 0) tails.push({ ...next, entries: overflow });
        entries.length = WORKSPACE_WALK_DIR_BATCH;
      }
      list(next.dir, next.rel, entries);
      continue;
    }
    if (tHead >= tails.length) break;
    const tail = tails[tHead++]!;
    list(tail.dir, tail.rel, tail.entries);
  }
  return all;
}

export function clearWorkspaceFilesCache(): void {
  workspaceFilesCache.clear();
}

export function listWorkspaceFiles(cwd: string, query: string, limit = 80): ReadonlyArray<string> {
  const normCwd = NodePath.resolve(cwd);
  const now = Date.now();
  let cached = workspaceFilesCache.get(normCwd);
  if (!cached || now - cached.fetchedAt >= WORKSPACE_FILES_CACHE_TTL_MS) {
    const entries = walkWorkspaceFilesUncached(normCwd);
    cached = { fetchedAt: now, entries };
    setBoundedMap(workspaceFilesCache, normCwd, cached, WORKSPACE_FILES_CACHE_MAX_CWDS);
  }

  const q = query.trim().toLowerCase();
  const matched: Array<{ readonly rel: string; readonly lowerBase: string; readonly score: number }> = [];
  const cap = limit * 3;
  for (const item of cached.entries) {
    if (q && !item.lowerRel.includes(q)) continue;
    const score = q ? (item.lowerBase.startsWith(q) ? 0 : item.lowerBase.includes(q) ? 1 : 2) : 0;
    matched.push({ rel: item.rel, lowerBase: item.lowerBase, score });
    if (!q && matched.length >= cap) break;
  }

  matched.sort((a, b) => a.score - b.score || a.rel.length - b.rel.length || a.rel.localeCompare(b.rel));
  return matched.slice(0, limit).map((m) => m.rel);
}

export interface NormalizedTokenUsage {
  readonly usedTokens: number;
  readonly contextWindow?: number;
  readonly autoCompactThreshold?: number;
  readonly promptCacheExpiresAt?: string;
  readonly promptCacheTtlMs?: number;
  readonly inputTokens?: number;
  readonly cachedInputTokens?: number;
  readonly outputTokens?: number;
  readonly reasoningOutputTokens?: number;
  readonly cacheHitPercent?: number;
}

export interface TokenUsageInput {
  readonly usedTokens: number;
  readonly maxTokens?: number | null | undefined;
  readonly contextWindow?: number | null | undefined;
  readonly autoCompactThreshold?: number | undefined;
  readonly promptCacheExpiresAt?: string | undefined;
  readonly promptCacheTtlMs?: number | undefined;
  readonly inputTokens?: number | null | undefined;
  readonly cachedInputTokens?: number | null | undefined;
  readonly outputTokens?: number | null | undefined;
  readonly reasoningOutputTokens?: number | null | undefined;
}

function optionalNonNegInt(val: number | null | undefined): number | undefined {
  return typeof val === "number" && Number.isFinite(val) && val >= 0 ? Math.round(val) : undefined;
}

export function normalizeTokenUsage(
  incoming: TokenUsageInput,
  previous?: NormalizedTokenUsage | null,
): { readonly next: NormalizedTokenUsage; readonly changed: boolean } | null {
  if (!Number.isFinite(incoming.usedTokens) || incoming.usedTokens < 0) return null;
  const usedTokens = Math.round(incoming.usedTokens);
  const rawWin = incoming.maxTokens ?? incoming.contextWindow;
  const contextWindow =
    typeof rawWin === "number" && Number.isFinite(rawWin) && rawWin > 0
      ? Math.round(rawWin)
      : previous?.contextWindow;
  const autoCompactThreshold =
    incoming.autoCompactThreshold ?? previous?.autoCompactThreshold;
  const promptCacheExpiresAt =
    incoming.promptCacheExpiresAt ?? previous?.promptCacheExpiresAt;
  const promptCacheTtlMs =
    optionalNonNegInt(incoming.promptCacheTtlMs) ?? previous?.promptCacheTtlMs;
  const inputTokens = optionalNonNegInt(incoming.inputTokens);
  const cachedInputTokens = optionalNonNegInt(incoming.cachedInputTokens);
  const outputTokens = optionalNonNegInt(incoming.outputTokens);
  const reasoningOutputTokens = optionalNonNegInt(incoming.reasoningOutputTokens);
  const cacheHitPercent =
    inputTokens !== undefined && inputTokens > 0 && cachedInputTokens !== undefined
      ? Math.min(100, Math.round((Math.min(cachedInputTokens, inputTokens) / inputTokens) * 1000) / 10)
      : undefined;
  const next: NormalizedTokenUsage = {
    usedTokens,
    ...(contextWindow !== undefined ? { contextWindow } : {}),
    ...(autoCompactThreshold !== undefined ? { autoCompactThreshold } : {}),
    ...(promptCacheExpiresAt !== undefined ? { promptCacheExpiresAt } : {}),
    ...(promptCacheTtlMs !== undefined ? { promptCacheTtlMs } : {}),
    ...(inputTokens !== undefined ? { inputTokens } : {}),
    ...(cachedInputTokens !== undefined ? { cachedInputTokens } : {}),
    ...(outputTokens !== undefined ? { outputTokens } : {}),
    ...(reasoningOutputTokens !== undefined ? { reasoningOutputTokens } : {}),
    ...(cacheHitPercent !== undefined ? { cacheHitPercent } : {}),
  };
  const changed =
    !previous ||
    previous.usedTokens !== next.usedTokens ||
    previous.contextWindow !== next.contextWindow ||
    previous.autoCompactThreshold !== next.autoCompactThreshold ||
    previous.promptCacheExpiresAt !== next.promptCacheExpiresAt ||
    previous.promptCacheTtlMs !== next.promptCacheTtlMs ||
    previous.inputTokens !== next.inputTokens ||
    previous.cachedInputTokens !== next.cachedInputTokens ||
    previous.outputTokens !== next.outputTokens ||
    previous.reasoningOutputTokens !== next.reasoningOutputTokens ||
    previous.cacheHitPercent !== next.cacheHitPercent;
  return { next, changed };
}

export type SessionTitleSource = "default" | "fallback" | "generated" | "native" | "manual";

export function normalizeSessionTitle(
  raw: string | null | undefined,
  maxLen = 80,
): string | null {
  if (typeof raw !== "string") return null;
  const cleaned = raw
    .replace(/[\x00-\x1f\x7f]+/gu, " ")
    .replace(/\s+/gu, " ")
    .trim();
  if (!cleaned) return null;
  return clipText(cleaned, maxLen);
}

export function supportsNativeSessionTitle(driverKind: string): boolean {
  // Kiro uses ACP `session_info_update.title` for transient per-step focus updates,
  // and Claude only echoes titles we explicitly applied via `applyThreadTitle`.
  return driverKind !== "kiro" && driverKind !== "claudeAgent";
}

export function resolveNativeSessionTitle(input: {
  readonly driverKind: string;
  readonly titleSource: SessionTitleSource;
  readonly incomingTitle: string | null | undefined;
}): string | null {
  if (!supportsNativeSessionTitle(input.driverKind)) return null;
  if (input.titleSource === "manual") return null;
  return normalizeSessionTitle(input.incomingTitle);
}

export interface TranscriptSummaryEntry {
  readonly role: "user" | "assistant";
  readonly text: string;
}

/**
 * Slices a rolling transcript summary down to at most `keepTurns` user turns (plus their
 * following assistant replies). If `totalVisibleTurns` exceeds the number of user turns stored in
 * the bounded summary window, drops from the tail by `totalVisibleTurns - keepTurns` turns.
 */
export function sliceTranscriptSummaryToTurns(
  entries: ReadonlyArray<TranscriptSummaryEntry>,
  keepTurns: number,
  totalVisibleTurns?: number,
): Array<TranscriptSummaryEntry> {
  if (keepTurns <= 0 || entries.length === 0) return [];
  const userTurnsInWindow = entries.reduce((acc, e) => acc + (e.role === "user" ? 1 : 0), 0);
  const total = Math.max(userTurnsInWindow, Math.max(0, Math.floor(totalVisibleTurns ?? 0)));
  if (keepTurns >= total) return [...entries];
  const turnsToDrop = total - keepTurns;
  const copy = [...entries];
  let dropped = 0;
  while (copy.length > 0 && dropped < turnsToDrop) {
    const last = copy.pop();
    if (last?.role === "user") {
      dropped += 1;
    }
  }
  return copy;
}

/** How many provider turns existed when a UI turn (1-based) began. */
export interface TurnStartMark {
  readonly uiTurn: number;
  readonly providerTurns: number;
}

/**
 * How many provider turns belong to the first `keptUiTurns` UI turns. The two do not match one to
 * one: a failed start has no provider turn, while continuations and compactions add extra ones.
 * Returns null when the boundary predates the turns this daemon has seen (a resumed session).
 */
export function countKeptProviderTurns(
  starts: ReadonlyArray<TurnStartMark>,
  keptUiTurns: number,
  providerTurns: number,
): number | null {
  const first = starts[0];
  if (!first || keptUiTurns < first.uiTurn - 1) return null;
  return starts.find((s) => s.uiTurn > keptUiTurns)?.providerTurns ?? providerTurns;
}
