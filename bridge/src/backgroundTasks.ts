// Background command/task snapshots and the provider log files behind them.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import { type OrchestrationV2TurnItem } from "@t3tools/contracts";

import { type CommandProcess } from "./agyCommands.ts";
import { setBoundedMap } from "./boundedMap.ts";

export interface BackgroundTaskSnapshot {
  readonly taskId: string;
  readonly kind: string;
  readonly itemId: string | null;
  readonly nativeItemId: string | null;
  readonly command: string | null;
  readonly description: string | null;
  readonly label: string;
  readonly awaited: boolean;
  readonly needsUserAction: boolean;
  readonly startedAtMs: number;
  readonly logPath: string | null;
}

/** A command that we saw going on in the background, before or without the harness listing it. */
export interface DetachedCommand {
  readonly taskId: string;
  readonly kind: string;
  readonly itemId: string;
  readonly nativeItemId: string | null;
  readonly command: string | null;
  readonly description: string | null;
  /** agy: the file that it writes the output to. */
  readonly agyLog?: string;
  /** agy: the process, if we could tell which one it is. */
  readonly process?: CommandProcess | null;
}

export function sanitizeBgLogToken(raw: string): string {
  const cleaned = raw
    .replace(/\.\.+/g, "_")
    .replace(/[^a-zA-Z0-9._-]/g, "_")
    .replace(/^\.+/, "");
  return cleaned.replace(/^_+$/, "") ? cleaned.slice(0, 64) : "task";
}

export function extractProviderLogPath(text: string | null | undefined): string | null {
  if (!text) return null;
  const fileUri = text.match(/Task logs are available at:\s*file:\/\/(\/[^\s"'<>]+)/i);
  if (fileUri?.[1]) {
    try {
      return decodeURIComponent(fileUri[1]);
    } catch {
      return fileUri[1];
    }
  }
  const claudeOutput = text.match(/Output is being written to:\s*(\/.+?\.output)(?=[.\s]|$)/);
  if (claudeOutput?.[1]) return claudeOutput[1];
  const outputFile = text.match(/\boutput_file["']?\s*[:=]\s*["']?(\/[^\s"'<>]+)/i);
  if (outputFile?.[1]) {
    return outputFile[1];
  }
  return null;
}

export interface ResolveAntigravityTaskLogOptions {
  /** Require a live transcript entry matching the command needle (no unrelated-task fallback). */
  strictCommandMatch?: boolean;
  /** Fall back to the newest unclaimed task-*.log in tasksDir when no transcript entry matched. */
  allowDirFallback?: boolean;
}

function collectEndedAntigravityTaskIds(
  parsed: { status?: string; type?: string; content?: string },
  endedTaskIds: Set<string>,
): void {
  const content = typeof parsed.content === "string" ? parsed.content : "";
  if (!content) return;

  // A start record rewritten to a non-RUNNING status is ended.
  if (
    content.includes("Tool is running as a background task with task id:") &&
    parsed.status &&
    parsed.status !== "RUNNING"
  ) {
    const m = content.match(/background task with task id:\s*[^\s/]+\/(task-[A-Za-z0-9_-]+)/);
    if (m?.[1]) endedTaskIds.add(m[1]);
  }

  // Append-only completion / cancellation lines (SYSTEM_MESSAGE or manage_task results).
  for (const m of content.matchAll(
    /Task(?:\s+id)?\s+"?[^\s"/]+\/(task-[A-Za-z0-9_-]+)"?\s+(?:finished|was\s+cancel(?:l)?ed|cancel(?:l)?ed|failed|completed|timed\s+out)/gi,
  )) {
    if (m[1]) endedTaskIds.add(m[1]);
  }
  for (const m of content.matchAll(
    /Task:\s*[^\s/]+\/(task-[A-Za-z0-9_-]+)\s*\r?\nStatus:\s*(?:DONE|CANCELED|CANCELLED|FAILED|ERROR|TIMED_OUT)\b/gi,
  )) {
    if (m[1]) endedTaskIds.add(m[1]);
  }
  if (
    parsed.type === "SYSTEM_MESSAGE" &&
    /(?:finished|cancel(?:l)?ed|failed|completed|timed\s+out)/i.test(content)
  ) {
    for (const m of content.matchAll(/\bsender=[^\s/]+\/(task-[A-Za-z0-9_-]+)/g)) {
      if (m[1]) endedTaskIds.add(m[1]);
    }
  }
}

export const MAX_BG_LOG_TAIL_BYTES = 256 * 1024;

export function readTailUtf8(
  filePath: string,
  maxBytes = MAX_BG_LOG_TAIL_BYTES,
): { text: string; truncated: boolean } {
  const st = NodeFS.statSync(filePath);
  if (st.size <= 0) return { text: "", truncated: false };
  const readSize = Math.min(st.size, Math.max(1024, maxBytes));
  const truncated = st.size > readSize;
  const fd = NodeFS.openSync(filePath, "r");
  try {
    const buf = Buffer.allocUnsafe(readSize);
    const bytesRead = NodeFS.readSync(fd, buf, 0, readSize, st.size - readSize);
    let text = buf.subarray(0, bytesRead).toString("utf8");
    if (truncated) {
      const nl = text.indexOf("\n");
      if (nl >= 0 && nl < 1024) {
        text = text.slice(nl + 1);
      }
    }
    return { text, truncated };
  } finally {
    NodeFS.closeSync(fd);
  }
}

export function pruneStaleFilesInDir(
  dir: string,
  options?: { maxAgeMs?: number; protectRecentMs?: number; nowMs?: number },
): { removed: number; reclaimedBytes: number } {
  const maxAgeMs = options?.maxAgeMs ?? 14 * 24 * 60 * 60 * 1000;
  const protectRecentMs = options?.protectRecentMs ?? 24 * 60 * 60 * 1000;
  const nowMs = options?.nowMs ?? Date.now();
  let removed = 0;
  let reclaimedBytes = 0;
  let entries: NodeFS.Dirent[];
  try {
    entries = NodeFS.readdirSync(dir, { withFileTypes: true });
  } catch {
    return { removed: 0, reclaimedBytes: 0 };
  }
  for (const ent of entries) {
    if (!ent.isFile()) continue;
    const full = NodePath.join(dir, ent.name);
    try {
      const st = NodeFS.statSync(full);
      const age = nowMs - st.mtimeMs;
      if (age < protectRecentMs || age <= maxAgeMs) continue;
      NodeFS.rmSync(full, { force: true });
      removed += 1;
      reclaimedBytes += st.size;
    } catch {}
  }
  return { removed, reclaimedBytes };
}

const AGY_HASH_DIR_CACHE_TTL_MS = 5_000;

const AGY_TRANSCRIPT_CACHE_MAX = 16;

const agyHashDirCache = new Map<string, { hashes: ReadonlyArray<string>; cachedAt: number }>();

const agyTranscriptCache = new Map<
  string,
  {
    size: number;
    mtimeMs: number;
    runningEntries: ReadonlyArray<{ taskId: string; content: string }>;
    endedTaskIds: ReadonlySet<string>;
  }
>();

export function clearAntigravityTaskLogCache(): void {
  agyHashDirCache.clear();
  agyTranscriptCache.clear();
}

function getAntigravityHashDirs(agyBase: string): ReadonlyArray<string> | null {
  const now = Date.now();
  const cached = agyHashDirCache.get(agyBase);
  if (cached && now - cached.cachedAt < AGY_HASH_DIR_CACHE_TTL_MS) {
    return cached.hashes;
  }
  try {
    const hashes = NodeFS.readdirSync(agyBase);
    agyHashDirCache.set(agyBase, { hashes, cachedAt: now });
    return hashes;
  } catch {
    agyHashDirCache.delete(agyBase);
    return null;
  }
}

function readAntigravityTasksCached(transcriptPath: string): {
  readonly runningEntries: ReadonlyArray<{ taskId: string; content: string }>;
  readonly endedTaskIds: ReadonlySet<string>;
} {
  const st = NodeFS.statSync(transcriptPath);
  const cached = agyTranscriptCache.get(transcriptPath);
  if (cached && cached.size === st.size && cached.mtimeMs === st.mtimeMs) {
    return cached;
  }
  const readSize = Math.min(st.size, 256 * 1024);
  const runningEntries: Array<{ taskId: string; content: string }> = [];
  const endedTaskIds = new Set<string>();
  const fd = NodeFS.openSync(transcriptPath, "r");
  try {
    const buf = Buffer.allocUnsafe(readSize);
    const bytesRead = NodeFS.readSync(fd, buf, 0, readSize, st.size - readSize);
    const lines = buf.subarray(0, bytesRead).toString("utf8").split("\n").reverse();
    for (const line of lines) {
      if (!line.includes("task-")) continue;
      let parsed: { status?: string; type?: string; content?: string } | null = null;
      try {
        parsed = JSON.parse(line) as { status?: string; type?: string; content?: string };
      } catch {
        continue;
      }
      if (!parsed || typeof parsed !== "object") continue;
      collectEndedAntigravityTaskIds(parsed, endedTaskIds);
      if (!line.includes("Tool is running as a background task with task id:")) continue;
      if (parsed.status !== "RUNNING" || typeof parsed.content !== "string") continue;
      const m = parsed.content.match(/background task with task id:\s*[^\s/]+\/(task-[A-Za-z0-9_-]+)/);
      if (!m?.[1] || endedTaskIds.has(m[1])) continue;
      runningEntries.push({ taskId: m[1], content: parsed.content });
    }
  } finally {
    NodeFS.closeSync(fd);
  }
  setBoundedMap(
    agyTranscriptCache,
    transcriptPath,
    { size: st.size, mtimeMs: st.mtimeMs, runningEntries, endedTaskIds },
    AGY_TRANSCRIPT_CACHE_MAX,
  );
  return { runningEntries, endedTaskIds };
}

/** Whether agy noted the end of the task with this log. It notes none for a command that a signal ended. */
export function isAntigravityTaskOver(logPath: string): boolean {
  const transcriptPath = NodePath.join(NodePath.dirname(logPath), "..", "logs", "transcript.jsonl");
  try {
    return readAntigravityTasksCached(transcriptPath).endedTaskIds.has(NodePath.basename(logPath, ".log"));
  } catch {
    return false;
  }
}

/**
 * Upstream closes the item of a command that agy runs as a daemon when the turn ends, though the
 * command goes on. The exit code comes with its real end.
 */
export function endedWithoutExitCode(item: OrchestrationV2TurnItem): boolean {
  return item.type === "command_execution" && item.status === "completed" && item.exitCode == null;
}

export function resolveAntigravityTaskLogPath(
  runtimeDir: string,
  nativeThreadId: string | null | undefined,
  command: string | null,
  claimedPaths: ReadonlySet<string>,
  options?: ResolveAntigravityTaskLogOptions,
): string | null {
  if (!nativeThreadId || !nativeThreadId.trim()) return null;
  const strictCommandMatch = options?.strictCommandMatch === true;
  const allowDirFallback = options?.allowDirFallback !== false;
  const agyBase = NodePath.join(runtimeDir, "userdata", "providers", "antigravity");
  const hashes = getAntigravityHashDirs(agyBase);
  if (!hashes || hashes.length === 0) return null;
  const cmdNeedle = command
    ? command
        .split(/\r?\n/)
        .map((l) => l.trim())
        .find((l) => l.length > 0)
        ?.slice(0, 64) ?? null
    : null;

  for (const hash of hashes) {
    const sysGen = NodePath.join(
      agyBase,
      hash,
      "antigravity-acp",
      "brain",
      nativeThreadId.trim(),
      ".system_generated",
    );
    const tasksDir = NodePath.join(sysGen, "tasks");
    if (!NodeFS.existsSync(tasksDir)) continue;

    // 1. Inspect cached tail of transcript.jsonl in reverse (newest -> oldest) so append-only
    //    completion/cancellation entries supersede earlier RUNNING start lines.
    const transcriptPath = NodePath.join(sysGen, "logs", "transcript.jsonl");
    try {
      const runningEntries = readAntigravityTasksCached(transcriptPath).runningEntries;
      let fallbackRunningLog: string | null = null;
      for (const entry of runningEntries) {
        const logFile = NodePath.join(tasksDir, `${entry.taskId}.log`);
        if (!NodeFS.existsSync(logFile) || claimedPaths.has(logFile)) continue;
        if (cmdNeedle && entry.content.includes(cmdNeedle)) {
          return logFile;
        }
        if (!strictCommandMatch && !fallbackRunningLog) fallbackRunningLog = logFile;
      }
      if (!strictCommandMatch && fallbackRunningLog) return fallbackRunningLog;
    } catch {}

    if (!allowDirFallback) continue;

    // 2. Fallback: newest unclaimed task-*.log file inside tasksDir.
    try {
      const files = NodeFS.readdirSync(tasksDir)
        .filter((f) => /^task-[A-Za-z0-9_-]+\.log$/.test(f))
        .map((f) => {
          const full = NodePath.join(tasksDir, f);
          try {
            return { full, mtimeMs: NodeFS.statSync(full).mtimeMs };
          } catch {
            return null;
          }
        })
        .filter((x): x is { full: string; mtimeMs: number } => x !== null && !claimedPaths.has(x.full))
        .sort((a, b) => b.mtimeMs - a.mtimeMs);
      if (files[0]) return files[0].full;
    } catch {}
  }
  return null;
}

export function buildBackgroundTaskSnapshots(
  tasks: ReadonlyArray<object> | null | undefined,
  itemCache: ReadonlyMap<string, OrchestrationV2TurnItem>,
  startedAtByTask: Map<string, number>,
  logPathForTask: (
    taskId: string,
    itemId: string | null,
    command: string | null,
    providerLogPath: string | null,
  ) => string | null,
  nowMs = Date.now(),
): BackgroundTaskSnapshot[] {
  if (!tasks || tasks.length === 0) return [];
  const seen = new Set<string>();
  const out: BackgroundTaskSnapshot[] = [];
  for (const raw of tasks as ReadonlyArray<Record<string, unknown>>) {
    const taskId = typeof raw.taskId === "string" ? raw.taskId.trim() : "";
    if (!taskId || seen.has(taskId)) continue;
    seen.add(taskId);
    const kind = typeof raw.kind === "string" && raw.kind.trim() ? raw.kind.trim() : "background_task";
    const nativeItemId =
      typeof raw.nativeItemId === "string" && raw.nativeItemId.trim() ? raw.nativeItemId.trim() : null;
    let itemId =
      typeof raw.itemId === "string" && raw.itemId.trim() ? raw.itemId.trim() : null;
    let command =
      typeof raw.command === "string" && raw.command.trim() ? raw.command.trim() : null;
    const description =
      typeof raw.description === "string" && raw.description.trim() ? raw.description.trim() : null;
    const awaited = raw.awaited === true;
    const needsUserAction = raw.needsUserAction === true;

    let matchedItem: OrchestrationV2TurnItem | undefined = itemId ? itemCache.get(itemId) : undefined;
    if (!matchedItem) {
      const key = nativeItemId ?? taskId;
      for (const candidate of itemCache.values()) {
        if (
          candidate.id === key ||
          candidate.nativeItemRef?.nativeId === key ||
          (kind === "subagent" && candidate.type === "subagent" && candidate.subagentId === taskId)
        ) {
          matchedItem = candidate;
        }
      }
    }
    let providerLogPath: string | null = null;
    if (matchedItem) {
      if (!itemId) itemId = matchedItem.id;
      if (!command && matchedItem.type === "command_execution" && typeof matchedItem.input === "string" && matchedItem.input.trim()) {
        command = matchedItem.input.trim();
      }
      if (matchedItem.type === "command_execution" && typeof matchedItem.output === "string") {
        providerLogPath = extractProviderLogPath(matchedItem.output);
      } else if (matchedItem.type === "dynamic_tool" && typeof matchedItem.output === "string") {
        providerLogPath = extractProviderLogPath(matchedItem.output);
      }
    }

    const firstCmdLine = command
      ? command
          .split(/\r?\n/)
          .map((l) => l.trim())
          .find((l) => l.length > 0) ?? null
      : null;
    const label = description ?? firstCmdLine ?? (kind === "subagent" ? "subagent" : kind === "monitor" ? "monitor" : "background task");

    let startedAtMs = startedAtByTask.get(taskId);
    if (startedAtMs === undefined) {
      startedAtMs = nowMs;
      startedAtByTask.set(taskId, startedAtMs);
    }

    const logPath = logPathForTask(taskId, itemId, command, providerLogPath);
    out.push({
      taskId,
      kind,
      itemId,
      nativeItemId,
      command,
      description,
      label,
      awaited,
      needsUserAction,
      startedAtMs,
      logPath,
    });
  }
  return out;
}

export function detectBackgroundCommandTask(
  item: OrchestrationV2TurnItem,
  commandOutput?: string | null,
): DetachedCommand | null {
  if (item.type !== "command_execution" || item.status !== "running") {
    return null;
  }
  const isMonitor = "monitor" in item && item.monitor === true;
  const combinedOut = `${typeof item.output === "string" ? item.output : ""}\n${commandOutput ?? ""}`;
  const looksDetached =
    isMonitor ||
    combinedOut.includes("Tool is running as a background task with task id:") ||
    combinedOut.includes("Task logs are available at:") ||
    /\boutput_file["']?\s*[:=]/i.test(combinedOut);
  if (!looksDetached) {
    return null;
  }
  return detachedCommandOf(item);
}

/** What we note about a command that goes on in the background. */
export function detachedCommandOf(
  item: Extract<OrchestrationV2TurnItem, { readonly type: "command_execution" }>,
): DetachedCommand {
  const textOf = (value: unknown) => (typeof value === "string" && value.trim() ? value.trim() : null);
  const nativeItemId = textOf(item.nativeItemRef?.nativeId);
  return {
    taskId: nativeItemId ?? item.id,
    kind: "monitor" in item && item.monitor === true ? "monitor" : "command",
    itemId: item.id,
    nativeItemId,
    command: textOf(item.input),
    description: "description" in item ? textOf(item.description) : null,
  };
}

export function backgroundTasksEqual(
  a: ReadonlyArray<BackgroundTaskSnapshot>,
  b: ReadonlyArray<BackgroundTaskSnapshot>,
): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    const x = a[i];
    const y = b[i];
    if (
      !x ||
      !y ||
      x.taskId !== y.taskId ||
      x.kind !== y.kind ||
      x.itemId !== y.itemId ||
      x.command !== y.command ||
      x.description !== y.description ||
      x.label !== y.label ||
      x.awaited !== y.awaited ||
      x.needsUserAction !== y.needsUserAction ||
      x.logPath !== y.logPath
    ) {
      return false;
    }
  }
  return true;
}

export function countPendingBackgroundTasks(
  tasks:
    | ReadonlyArray<{ readonly awaited?: boolean | undefined; readonly kind?: string | undefined }>
    | null
    | undefined,
): number {
  if (!tasks || tasks.length === 0) return 0;
  return tasks.filter(
    (t) => t.awaited === true || t.kind === "subagent" || t.kind === "background_task",
  ).length;
}
