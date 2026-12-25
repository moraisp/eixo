// Projects subagent turn items into the read-only transcript shown by the TUI.
import { type OrchestrationV2TurnItem } from "@t3tools/contracts";

import { clipText, normalizeToolSummary, thoughtSummaryLine } from "./presenter.ts";

export interface SubagentTranscriptEntry {
  readonly id: string;
  readonly kind: "reasoning" | "tool" | "command" | "assistant" | "report" | "error";
  readonly actionKind?: string | undefined;
  readonly title: string;
  readonly filePath?: string | null | undefined;
  readonly summary?: string | null | undefined;
  readonly text: string;
  readonly status: string;
  readonly exitCode?: number | null | undefined;
}

export interface SubagentLiveSnapshot {
  readonly id: string;
  readonly childThreadId: string | null;
  readonly nativeTaskId: string | null;
  readonly title: string;
  readonly prompt: string;
  readonly model: string | null;
  readonly status: string;
  readonly summary: string | null;
  readonly activity: string | null;
  readonly stepCount: number;
  readonly startedAtMs: number;
  readonly logPath: string | null;
  readonly external?: boolean | undefined;
  readonly command?: string | null | undefined;
  readonly entries?: ReadonlyArray<SubagentTranscriptEntry>;
}

export interface SubagentLiveRecord {
  id: string;
  childThreadId: string | null;
  nativeTaskId: string | null;
  title: string;
  prompt: string;
  model: string | null;
  status: string;
  summary: string | null;
  activity: string | null;
  stepCount: number;
  startedAtMs: number;
  logPath: string | null;
  external: boolean;
  command: string | null;
  entries: SubagentTranscriptEntry[];
  entryIndexById: Map<string, number>;
  flushTimer: ReturnType<typeof setTimeout> | null;
}

const MAX_SUBAGENT_ENTRIES = 200;

/** Adds an entry, dropping the oldest ones once a long-running subagent passes the cap. */
export function appendSubagentEntry(rec: SubagentLiveRecord, entry: SubagentTranscriptEntry): void {
  rec.entries.push(entry);
  if (rec.entries.length > MAX_SUBAGENT_ENTRIES) {
    rec.entries.splice(0, rec.entries.length - MAX_SUBAGENT_ENTRIES);
    rec.entryIndexById.clear();
    rec.entries.forEach((e, idx) => rec.entryIndexById.set(e.id, idx));
  } else {
    rec.entryIndexById.set(entry.id, rec.entries.length - 1);
  }
}

function shortSubagentPathTail(filePath: string): string {
  const parts = filePath.replace(/\/+$/, "").split("/").filter(Boolean);
  if (parts.length === 0) return filePath;
  if (parts.length === 1) return parts[0]!;
  return `${parts[parts.length - 2]}/${parts[parts.length - 1]}`;
}

function isRedundantSubagentAck(text: string, hasReport: boolean): boolean {
  if (!hasReport) return false;
  const trimmed = text.trim();
  if (trimmed.length >= 160) return false;
  const lower = trimmed.toLowerCase();
  return (
    lower.includes("sent") ||
    lower.includes("summary") ||
    lower.includes("caller") ||
    lower.includes("parent")
  );
}

export function serializeSubagentEntries(
  entries: ReadonlyArray<SubagentTranscriptEntry>,
): ReadonlyArray<SubagentTranscriptEntry> {
  return entries.slice(-80).map((entry) => {
    let text = "";
    if (entry.kind === "reasoning") {
      text = entry.text.slice(0, 400);
    } else if (entry.kind === "command") {
      const activePlainCmd =
        (entry.status === "running" || entry.status === "pending") &&
        (entry.actionKind ?? "command") === "command";
      if (entry.status === "failed" || activePlainCmd) {
        text = entry.text.length > 1024 ? entry.text.slice(-1024) : entry.text;
      }
    } else if (entry.kind === "tool") {
      if (entry.status === "failed") {
        text = entry.text.slice(0, 400);
      }
    } else if (entry.kind === "error") {
      text = entry.text.slice(0, 1000);
    } else if (entry.kind === "assistant" || entry.kind === "report") {
      text = entry.text.slice(0, 12_000);
    }
    return {
      ...entry,
      text,
    };
  });
}

function formatSubagentWorkLabel(entry: SubagentTranscriptEntry): string {
  const running = entry.status === "running" || entry.status === "pending";
  const shortFp = entry.filePath ? shortSubagentPathTail(entry.filePath) : null;
  const title = entry.title.trim();
  const kind = entry.actionKind ?? (entry.kind === "command" ? "command" : "tool");
  switch (kind) {
    case "read":
      return `${running ? "Reading" : "Read"} ${shortFp ?? title}`;
    case "edit": {
      const isCreate = title.startsWith("Created ");
      const verb = isCreate
        ? running
          ? "Creating"
          : "Created"
        : running
          ? "Editing"
          : "Edited";
      const target =
        shortFp ?? title.replace(/^(Created|Edited)\s+/, "");
      return `${verb} ${target}`;
    }
    case "delete":
      return `${running ? "Deleting" : "Deleted"} ${shortFp ?? title.replace(/^Deleted\s+/, "")}`;
    case "search":
      return `${running ? "Searching" : "Searched"} ${clipText(title.replace(/^Search\s+/, ""), 64)}`;
    case "web":
      return `${running ? "Fetching" : "Web"} ${clipText(title.replace(/^Web:\s+/, ""), 64)}`;
    case "command": {
      const suffix =
        typeof entry.exitCode === "number" && entry.exitCode !== 0
          ? ` (exit ${entry.exitCode})`
          : "";
      return `${running ? "Running" : "Ran"} ${clipText(title, 72)}${suffix}`;
    }
    case "report":
      return running ? "Sending report" : "Sent report";
    case "error":
      return `Error ${title || entry.text.split(/\r?\n/)[0] || ""}`.trim();
    default:
      return shortFp ? `${title} ${shortFp}` : title;
  }
}

export function formatSubagentTranscript(input: {
  readonly title: string;
  readonly model: string | null;
  readonly prompt: string;
  readonly status: string;
  readonly summary: string | null;
  readonly entries: ReadonlyArray<SubagentTranscriptEntry>;
}): string {
  const lines: string[] = [];
  const modelTag = input.model ? ` (${input.model})` : "";
  lines.push(`● ${input.title}${modelTag} · ${input.status}`);
  const firstPromptLine = input.prompt
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => l.length > 0);
  if (firstPromptLine) {
    lines.push(`› ${firstPromptLine.slice(0, 120)}`);
  }

  const workItems = input.entries.filter((e) => e.kind !== "assistant");
  const hasReport = input.entries.some((e) => e.kind === "report" && e.text.trim().length > 0);
  const messageOutputs: string[] = [];
  const seenOutputs = new Set<string>();
  for (const entry of input.entries) {
    if (entry.kind !== "report" && entry.kind !== "assistant") continue;
    const cleaned = entry.text.trim();
    if (!cleaned) continue;
    if (entry.kind === "assistant" && isRedundantSubagentAck(cleaned, hasReport)) continue;
    if (seenOutputs.has(cleaned)) continue;
    seenOutputs.add(cleaned);
    messageOutputs.push(cleaned);
  }
  if (messageOutputs.length === 0 && input.summary && input.summary.trim()) {
    messageOutputs.push(input.summary.trim());
  }

  for (let i = 0; i < workItems.length; i += 1) {
    const entry = workItems[i]!;
    const isLast = i + 1 === workItems.length;
    const branch = isLast ? "└─ " : "├─ ";
    const rail = isLast ? "   " : "│  ";
    const running = entry.status === "running" || entry.status === "pending";
    if (entry.kind === "reasoning") {
      const thought =
        entry.summary?.trim() ||
        thoughtSummaryLine(entry.text) ||
        entry.text
          .split(/\r?\n/)
          .map((l) => l.trim())
          .find((l) => l.length > 0) ||
        "";
      if (!thought) continue;
      const lbl = running ? "Thinking" : "Thought";
      lines.push(`${branch}◇ ${lbl}: ${thought.slice(0, 120)}`);
      continue;
    }

    const mark = running ? "⠋" : entry.status === "failed" || entry.status === "interrupted" || entry.kind === "error" ? "✗" : "✓";
    lines.push(`${branch}${mark} ${formatSubagentWorkLabel(entry)}`);

    const showOutput =
      entry.kind === "error" ||
      entry.status === "failed" ||
      (entry.kind === "command" && running && (entry.actionKind ?? "command") === "command");
    if (showOutput && entry.text.trim()) {
      const outLines = entry.text.trimEnd().split(/\r?\n/).slice(-4);
      for (const ol of outLines) {
        lines.push(`${rail}  ${ol}`);
      }
    }
  }

  for (const body of messageOutputs) {
    lines.push("");
    lines.push(body);
  }

  return `${lines.join("\n")}\n`;
}

export function unescapeTruncatedJsonString(raw: string): string {
  const truncatedMatch = raw.match(/\r?\n?<truncated \d+ bytes>\s*$/);
  const wasTruncated = truncatedMatch !== null;
  const withoutMarker = wasTruncated ? raw.slice(0, truncatedMatch.index) : raw;
  const trimmed = withoutMarker.trim();

  if (trimmed.startsWith('"')) {
    if (!wasTruncated && trimmed.endsWith('"') && trimmed.length >= 2) {
      try {
        const parsed: unknown = JSON.parse(trimmed);
        if (typeof parsed === "string") {
          return parsed;
        }
      } catch {
        // Fall through to lenient escape decoder.
      }
    }
    let inner = trimmed.slice(1);
    if (inner.endsWith('"')) {
      let backslashes = 0;
      for (let i = inner.length - 2; i >= 0 && inner[i] === "\\"; i -= 1) {
        backslashes += 1;
      }
      if (backslashes % 2 === 0) {
        inner = inner.slice(0, -1);
      }
    }
    let decoded = "";
    for (let i = 0; i < inner.length; i += 1) {
      const ch = inner[i]!;
      if (ch !== "\\") {
        decoded += ch;
        continue;
      }
      if (i + 1 >= inner.length) {
        // Incomplete escape right at truncation boundary.
        break;
      }
      const esc = inner[i + 1]!;
      i += 1;
      switch (esc) {
        case "n":
          decoded += "\n";
          break;
        case "r":
          decoded += "\r";
          break;
        case "t":
          decoded += "\t";
          break;
        case '"':
          decoded += '"';
          break;
        case "\\":
          decoded += "\\";
          break;
        case "/":
          decoded += "/";
          break;
        case "b":
          decoded += "\b";
          break;
        case "f":
          decoded += "\f";
          break;
        case "u": {
          const hex = inner.slice(i + 1, i + 5);
          if (/^[0-9a-fA-F]{4}$/.test(hex)) {
            decoded += String.fromCharCode(parseInt(hex, 16));
            i += 4;
          } else {
            // Incomplete \uXXXX at truncation boundary.
            i = inner.length;
          }
          break;
        }
        default:
          decoded += esc;
          break;
      }
    }
    return wasTruncated ? `${decoded}\n\n*(… truncated)*` : decoded;
  }

  return wasTruncated ? `${withoutMarker}\n\n*(… truncated)*` : raw;
}

export function projectSubagentTurnItem(
  item: OrchestrationV2TurnItem,
): { entry: SubagentTranscriptEntry; activity: string | null; isStep: boolean } | null {
  if (item.type === "reasoning") {
    const text = item.text ?? "";
    const firstLine =
      text
        .split(/\r?\n/)
        .map((l) => l.trim())
        .find((l) => l.length > 0) ?? "";
    const first = thoughtSummaryLine(firstLine);
    return {
      entry: {
        id: item.id,
        kind: "reasoning",
        title: "Thinking",
        summary: first || null,
        text,
        status: item.status,
      },
      activity: first ? `Thinking: ${first}` : "Thinking…",
      isStep: false,
    };
  }
  if (item.type === "assistant_message") {
    const text = item.text ?? "";
    return {
      entry: {
        id: item.id,
        kind: "assistant",
        title: "Response",
        text,
        status: item.status,
      },
      activity: item.status === "running" ? "Responding…" : null,
      isStep: false,
    };
  }
  if (item.type === "user_message" || item.type === "todo_list" || item.type === "compaction") {
    return null;
  }
  if (item.type === "command_execution") {
    const summary = normalizeToolSummary(item);
    const cmd = (typeof item.input === "string" ? item.input : item.title ?? "command")
      .split(/\r?\n/)
      .map((l) => l.trim())
      .find((l) => l.length > 0) ?? "command";
    const out = typeof item.output === "string" ? item.output : "";
    const verb =
      summary.actionKind === "search"
        ? "Searching"
        : summary.actionKind === "read"
          ? "Reading"
          : "Running";
    return {
      entry: {
        id: item.id,
        kind: "command",
        actionKind: summary.actionKind,
        title: cmd,
        filePath: summary.filePath,
        summary: summary.detailPreview,
        text: out,
        status: item.status,
        exitCode: item.exitCode ?? null,
      },
      activity: item.status === "running" ? `${verb} ${cmd}` : null,
      isStep: true,
    };
  }
  if (item.type === "dynamic_tool") {
    const toolName = (item.toolName ?? "").trim().toLowerCase();
    if (toolName === "send_message" && item.input && typeof item.input === "object" && !Array.isArray(item.input)) {
      const rec = item.input as Record<string, unknown>;
      const rawMsg =
        typeof rec.Message === "string"
          ? rec.Message
          : typeof rec.message === "string"
            ? rec.message
            : typeof rec.content === "string"
              ? rec.content
              : "";
      if (rawMsg.trim().length > 0) {
        return {
          entry: {
            id: item.id,
            kind: "report",
            actionKind: "report",
            title: "Sent report",
            text: unescapeTruncatedJsonString(rawMsg),
            status: item.status,
          },
          activity: item.status === "running" ? "Sending report…" : null,
          isStep: true,
        };
      }
    }
    const summary = normalizeToolSummary(item);
    const label = summary.label || item.title || item.type;
    const preview = summary.detailPreview ?? "";
    return {
      entry: {
        id: item.id,
        kind: "tool",
        actionKind: summary.actionKind,
        title: label,
        filePath: summary.filePath,
        summary: summary.detailPreview,
        text: item.status === "failed" ? preview : "",
        status: item.status,
      },
      activity: item.status === "running" ? label : null,
      isStep: true,
    };
  }
  if (item.type === "error") {
    const summary = normalizeToolSummary(item);
    return {
      entry: {
        id: item.id,
        kind: "error",
        actionKind: "error",
        title: summary.label || "Error",
        text: summary.detailPreview ?? "",
        status: "failed",
      },
      activity: null,
      isStep: true,
    };
  }
  const summary = normalizeToolSummary(item);
  const label = summary.label || item.title || item.type;
  const preview = summary.detailPreview ?? "";
  return {
    entry: {
      id: item.id,
      kind: "tool",
      actionKind: summary.actionKind,
      title: label,
      filePath: summary.filePath,
      summary: summary.detailPreview,
      text: item.status === "failed" ? preview : "",
      status: item.status,
    },
    activity: item.status === "running" ? label : null,
    isStep: true,
  };
}
