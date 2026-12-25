// What the subagents of a harness do, collected from the events of their threads.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { type OrchestrationV2TurnItem } from "@t3tools/contracts";
import { sanitizeBgLogToken } from "./backgroundTasks.ts";
import {
  appendSubagentEntry,
  type SubagentLiveRecord,
  type SubagentLiveSnapshot,
  type SubagentTranscriptEntry,
  formatSubagentTranscript,
  projectSubagentTurnItem,
  serializeSubagentEntries,
} from "./subagentTranscript.ts";
import type { PushEvent, TuiSession } from "./session.ts";

const SUBAGENT_FLUSH_INTERVAL_MS = 120;

/** Keeps the record of each subagent of a session up to date, and shows it to the clients and in a log file. */
export class SubagentTracker {
  readonly #push: PushEvent;
  readonly #logsDir: () => string;

  constructor(push: PushEvent, logsDir: () => string) {
    this.#push = push;
    this.#logsDir = logsDir;
  }

  snapshot(r: SubagentLiveRecord): SubagentLiveSnapshot {
    return {
      id: r.id,
      childThreadId: r.childThreadId,
      nativeTaskId: r.nativeTaskId,
      title: r.title,
      prompt: r.prompt,
      model: r.model,
      status: r.status,
      summary: r.summary,
      activity: r.activity,
      stepCount: r.stepCount,
      startedAtMs: r.startedAtMs,
      logPath: r.logPath,
      ...(r.external ? { external: true } : {}),
      ...(r.command ? { command: r.command } : {}),
      entries: serializeSubagentEntries(r.entries),
    };
  }

  #ensureSubagentLogFile(session: TuiSession, record: SubagentLiveRecord): string | null {
    if (record.logPath) return record.logPath;
    try {
      const dir = this.#logsDir();
      const file = NodePath.join(
        dir,
        `subagent-${sanitizeBgLogToken(session.sessionId)}-${sanitizeBgLogToken(record.id)}.log`,
      );
      record.logPath = file;
      NodeFS.writeFileSync(
        file,
        formatSubagentTranscript({
          title: record.title,
          model: record.model,
          prompt: record.prompt,
          status: record.status,
          summary: record.summary,
          entries: record.entries,
        }),
        { mode: 0o600 },
      );
      return file;
    } catch {
      return null;
    }
  }

  #flushSubagentActivity(session: TuiSession, record: SubagentLiveRecord): void {
    if (record.flushTimer) {
      clearTimeout(record.flushTimer);
      record.flushTimer = null;
    }
    const transcript = formatSubagentTranscript({
      title: record.title,
      model: record.model,
      prompt: record.prompt,
      status: record.status,
      summary: record.summary,
      entries: record.entries,
    });
    const logPath = this.#ensureSubagentLogFile(session, record);
    if (logPath) {
      try {
        NodeFS.writeFileSync(logPath, transcript, { mode: 0o600 });
      } catch {}
    }
    this.#push("subagent.activity", session.sessionId, {
      subagentId: record.id,
      childThreadId: record.childThreadId,
      status: record.status,
      activity: record.activity,
      stepCount: record.stepCount,
      transcript,
      logPath,
      entries: serializeSubagentEntries(record.entries),
    });
  }

  scheduleFlush(session: TuiSession, record: SubagentLiveRecord, immediate = false): void {
    if (immediate) {
      this.#flushSubagentActivity(session, record);
      return;
    }
    if (record.flushTimer) return;
    record.flushTimer = setTimeout(() => {
      record.flushTimer = null;
      this.#flushSubagentActivity(session, record);
    }, SUBAGENT_FLUSH_INTERVAL_MS);
    record.flushTimer.unref();
  }

  upsert(
    session: TuiSession,
    sa: Record<string, unknown>,
  ): { snap: SubagentLiveSnapshot; rec: SubagentLiveRecord } {
    const id = typeof sa.id === "string" && sa.id.trim() ? sa.id.trim() : `sa-${Date.now()}`;
    const childThreadId =
      typeof sa.childThreadId === "string" && sa.childThreadId.trim() ? sa.childThreadId.trim() : null;
    const nativeTaskRef =
      sa.nativeTaskRef && typeof sa.nativeTaskRef === "object"
        ? (sa.nativeTaskRef as { nativeId?: unknown })
        : null;
    const nativeTaskId =
      typeof nativeTaskRef?.nativeId === "string" && nativeTaskRef.nativeId.trim()
        ? nativeTaskRef.nativeId.trim()
        : null;
    const titleRaw =
      (typeof sa.title === "string" && sa.title.trim()) ||
      (typeof sa.label === "string" && sa.label.trim()) ||
      "";
    const prompt = typeof sa.prompt === "string" ? sa.prompt : "";
    const fallbackTitle =
      prompt
        .split(/\r?\n/)
        .map((l) => l.trim())
        .find((l) => l.length > 0)
        ?.slice(0, 72) || "subagent";
    const title = titleRaw || fallbackTitle;
    const model =
      (typeof sa.executedModel === "string" && sa.executedModel.trim()) ||
      (typeof sa.model === "string" && sa.model.trim()) ||
      null;
    const status = typeof sa.status === "string" && sa.status.trim() ? sa.status.trim() : "running";
    const summary =
      (typeof sa.summary === "string" && sa.summary.trim()) ||
      (typeof sa.result === "string" && sa.result.trim()) ||
      null;

    let rec = session.subagents.get(id);
    if (!rec) {
      rec = {
        id,
        childThreadId,
        nativeTaskId,
        title,
        prompt,
        model,
        status,
        summary,
        activity: status === "running" || status === "pending" ? "Starting…" : null,
        stepCount: 0,
        startedAtMs: Date.now(),
        logPath: null,
        external: false,
        command: null,
        entries: [],
        entryIndexById: new Map(),
        flushTimer: null,
      };
      session.subagents.set(id, rec);
    } else {
      if (childThreadId) rec.childThreadId = childThreadId;
      if (nativeTaskId) rec.nativeTaskId = nativeTaskId;
      if (titleRaw) rec.title = titleRaw;
      if (prompt) rec.prompt = prompt;
      if (model) rec.model = model;
      rec.status = status;
      if (summary) rec.summary = summary;
      if (status !== "running" && status !== "pending" && status !== "waiting") {
        rec.activity = null;
      }
    }
    if (rec.childThreadId) {
      session.subagentByChildThread.set(rec.childThreadId, rec.id);
    }
    this.#ensureSubagentLogFile(session, rec);
    return { snap: this.snapshot(rec), rec };
  }

  cancel(session: TuiSession, rec: SubagentLiveRecord): void {
    rec.status = "cancelled";
    rec.activity = null;
    this.#flushSubagentActivity(session, rec);
    this.#push("subagent.updated", session.sessionId, { subagent: this.snapshot(rec) });
  }

  cancelNative(session: TuiSession): void {
    for (const rec of session.subagents.values()) {
      if (rec.external) continue;
      if (rec.status !== "running" && rec.status !== "pending" && rec.status !== "waiting") continue;
      this.cancel(session, rec);
    }
  }

  registerFromTurnItem(
    session: TuiSession,
    item: Extract<OrchestrationV2TurnItem, { type: "subagent" }>,
  ): void {
    const id = item.subagentId;
    if (!id) return;
    if (item.childThreadId) {
      session.subagentByChildThread.set(item.childThreadId, id);
    }
    const existing = session.subagents.get(id);
    if (!existing || (item.status && item.status !== existing.status) || (item.result && !existing.summary)) {
      const { snap, rec } = this.upsert(session, {
        id,
        childThreadId: item.childThreadId ?? null,
        title: item.title ?? null,
        prompt: item.prompt ?? "",
        status: item.status,
        summary: item.result ?? null,
      });
      this.#push("subagent.updated", session.sessionId, { subagent: snap });
      this.scheduleFlush(session, rec, rec.status !== "running");
    }
  }

  onTurnItem(session: TuiSession, item: OrchestrationV2TurnItem): void {
    const subagentId = session.subagentByChildThread.get(item.threadId);
    if (!subagentId) return;
    const rec = session.subagents.get(subagentId);
    if (!rec) return;
    const projected = projectSubagentTurnItem(item);
    if (!projected) return;
    const existingIdx = rec.entryIndexById.get(projected.entry.id);
    if (existingIdx !== undefined) {
      const prev = rec.entries[existingIdx];
      // Preserve live command output accumulated from command_output.delta when turn_item lacks output.
      const mergedText =
        projected.entry.kind === "command" && !projected.entry.text && prev?.text
          ? prev.text
          : projected.entry.text;
      rec.entries[existingIdx] = { ...projected.entry, text: mergedText };
    } else if (projected.entry.kind === "assistant") {
      const incomingTrim = projected.entry.text.trim();
      const dupIdx = incomingTrim
        ? rec.entries.findIndex((e) => {
            if (e.kind !== "assistant") return false;
            const prevTrim = e.text.trim();
            if (!prevTrim) return false;
            return (
              prevTrim === incomingTrim ||
              prevTrim.startsWith(incomingTrim) ||
              incomingTrim.startsWith(prevTrim)
            );
          })
        : -1;
      if (dupIdx >= 0) {
        rec.entries[dupIdx] = projected.entry;
        rec.entryIndexById.set(projected.entry.id, dupIdx);
      } else {
        appendSubagentEntry(rec, projected.entry);
      }
    } else {
      appendSubagentEntry(rec, projected.entry);
      if (projected.isStep) rec.stepCount += 1;
    }
    if (projected.activity) {
      rec.activity = projected.activity;
    }
    this.scheduleFlush(session, rec, false);
  }

  onMessage(session: TuiSession, msg: { id: string; threadId: string; role: string; text: string; streaming?: boolean }): void {
    if (msg.role !== "assistant" || !msg.text) return;
    const subagentId = session.subagentByChildThread.get(msg.threadId);
    if (!subagentId) return;
    const rec = session.subagents.get(subagentId);
    if (!rec) return;
    const entryId = `msg:${msg.id}`;
    const existingIdx = rec.entryIndexById.get(entryId);
    const incomingTrim = msg.text.trim();
    const matchedIdx =
      existingIdx !== undefined
        ? existingIdx
        : rec.entries.findIndex((e) => {
            if (e.kind !== "assistant") return false;
            const prevTrim = e.text.trim();
            if (!prevTrim) return false;
            return (
              prevTrim === incomingTrim ||
              prevTrim.startsWith(incomingTrim) ||
              incomingTrim.startsWith(prevTrim)
            );
          });
    const entry: SubagentTranscriptEntry = {
      id: entryId,
      kind: "assistant",
      title: "Response",
      text: msg.text,
      status: msg.streaming ? "running" : "completed",
    };
    if (matchedIdx >= 0) {
      rec.entries[matchedIdx] = entry;
      rec.entryIndexById.set(entryId, matchedIdx);
    } else {
      appendSubagentEntry(rec, entry);
    }
    if (msg.streaming) {
      rec.activity = "Responding…";
    }
    this.scheduleFlush(session, rec, false);
  }

  onCommandDelta(
    session: TuiSession,
    childThreadId: string,
    itemId: string,
    chunk: string,
    replace: boolean,
  ): void {
    const subagentId = session.subagentByChildThread.get(childThreadId);
    if (!subagentId) return;
    const rec = session.subagents.get(subagentId);
    if (!rec) return;
    const existingIdx = rec.entryIndexById.get(itemId);
    if (existingIdx !== undefined) {
      const prev = rec.entries[existingIdx]!;
      const nextText = replace ? chunk : `${prev.text}${chunk}`;
      rec.entries[existingIdx] = {
        ...prev,
        text: nextText.length > 64 * 1024 ? nextText.slice(-64 * 1024) : nextText,
      };
    } else {
      appendSubagentEntry(rec, { id: itemId, kind: "command", title: "command", text: chunk, status: "running" });
    }
    this.scheduleFlush(session, rec, false);
  }
}
