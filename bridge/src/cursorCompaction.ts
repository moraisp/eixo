import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { DatabaseSync } from "node:sqlite";

export type CursorCompactionOutcome =
  | {
      readonly kind: "uncommitted";
      readonly runId: string;
      readonly summary: string;
      readonly checkpointBlobId: string | null;
    }
  | {
      readonly kind: "committed";
      readonly runId: string;
      readonly checkpointBlobId: string | null;
    };

export interface CursorCompactionCheckParams {
  readonly workspaceRef: string;
  readonly agentId: string;
  readonly runId?: string | null;
  readonly homeDir?: string;
}

export type CursorCompactionInspector = (
  params: CursorCompactionCheckParams,
) => CursorCompactionOutcome | null;

interface CursorRunRow {
  readonly run_id?: unknown;
  readonly status?: unknown;
  readonly result?: unknown;
  readonly start_checkpoint_ref_json?: unknown;
  readonly latest_checkpoint_ref_json?: unknown;
  readonly resume?: unknown;
}

function cursorWorkspaceSlug(workspaceRef: string): string {
  return workspaceRef
    .replace(/[^a-zA-Z0-9]/g, "-")
    .replace(/-+/g, "-")
    .replace(/^-+|-+$/g, "");
}

function md5Hex(input: string): string | null {
  try {
    return NodeCrypto.createHash("md5").update(input).digest("hex");
  } catch {
    return null;
  }
}

/**
 * Resolves `@cursor/sdk`'s SQLite `index.db` path for a workspace, matching
 * `getDefaultSdkStateRoot` (`~/.cursor/projects/<slug>/sdk-agent-store/<sha256|md5>/index.db`).
 */
export function cursorSdkIndexDbPath(
  workspaceRef: string,
  opts?: { readonly homeDir?: string },
): string | null {
  if (!workspaceRef) return null;
  const homeDir = opts?.homeDir ?? NodeOS.homedir();
  const slug = cursorWorkspaceSlug(workspaceRef);
  const base = NodePath.join(homeDir, ".cursor", "projects", slug, "sdk-agent-store");
  const sha256Hash = NodeCrypto.createHash("sha256").update(workspaceRef).digest("hex");
  const sha256Db = NodePath.join(base, sha256Hash, "index.db");
  if (NodeFS.existsSync(sha256Db)) return sha256Db;
  const md5Hash = md5Hex(workspaceRef);
  if (md5Hash) {
    const md5Db = NodePath.join(base, md5Hash, "index.db");
    if (NodeFS.existsSync(md5Db)) return md5Db;
  }
  return null;
}

function parseCheckpointBlobId(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = JSON.parse(trimmed) as { blobId?: unknown; blob_id?: unknown } | null;
    if (parsed && typeof parsed === "object") {
      if (typeof parsed.blobId === "string" && parsed.blobId.trim().length > 0) {
        return parsed.blobId.trim();
      }
      if (typeof parsed.blob_id === "string" && parsed.blob_id.trim().length > 0) {
        return parsed.blob_id.trim();
      }
    }
  } catch {
    // Ignore malformed checkpoint JSON.
  }
  return null;
}

function sameCheckpointRef(startJson: string, latestJson: string): boolean {
  if (startJson.trim() === latestJson.trim()) return true;
  const startBlob = parseCheckpointBlobId(startJson);
  const latestBlob = parseCheckpointBlobId(latestJson);
  return startBlob !== null && latestBlob !== null && startBlob === latestBlob;
}

function isSummarizeResume(raw: unknown): boolean {
  if (typeof raw !== "string" || raw.trim().length === 0) return false;
  try {
    const parsed = JSON.parse(raw) as { kind?: unknown } | null;
    return Boolean(parsed && typeof parsed === "object" && parsed.kind === "summarize");
  } catch {
    return raw.includes('"summarize"');
  }
}

/**
 * Inspects a finished Cursor `agent.summarize()` run in the local SDK SQLite index.
 *
 * Returns:
 * - `{ kind: "committed", ... }` when Cursor advanced the agent's conversation checkpoint.
 * - `{ kind: "uncommitted", summary, ... }` when Cursor finished and stored the generated summary
 *   in `runs.result`, but never advanced `latest_checkpoint_ref_json` (observed on large
 *   checkpoints with subagent state).
 * - `null` when the index or run cannot be read, did not finish, or has no summary.
 */
export function inspectCursorCompactionRun(
  params: CursorCompactionCheckParams,
): CursorCompactionOutcome | null {
  if (!params.workspaceRef || !params.agentId) return null;
  const dbPath = cursorSdkIndexDbPath(
    params.workspaceRef,
    params.homeDir ? { homeDir: params.homeDir } : undefined,
  );
  if (!dbPath) return null;

  let db: DatabaseSync | null = null;
  try {
    db = new DatabaseSync(dbPath, { readOnly: true, timeout: 1000 });
    let row: CursorRunRow | undefined;
    if (params.runId) {
      row = db
        .prepare(
          "SELECT run_id, status, result, start_checkpoint_ref_json, latest_checkpoint_ref_json, resume " +
            "FROM runs WHERE agent_id = ? AND run_id = ? LIMIT 1",
        )
        .get(params.agentId, params.runId) as CursorRunRow | undefined;
    } else {
      const latest = db
        .prepare(
          "SELECT run_id, status, result, start_checkpoint_ref_json, latest_checkpoint_ref_json, resume " +
            "FROM runs WHERE agent_id = ? ORDER BY turn_number DESC LIMIT 1",
        )
        .get(params.agentId) as CursorRunRow | undefined;
      if (latest && isSummarizeResume(latest.resume)) {
        row = latest;
      }
    }
    if (!row || typeof row.run_id !== "string" || typeof row.status !== "string") return null;
    if (row.status.toLowerCase() !== "finished") return null;

    const startRef =
      typeof row.start_checkpoint_ref_json === "string" &&
      row.start_checkpoint_ref_json.trim().length > 0
        ? row.start_checkpoint_ref_json
        : null;
    const latestRef =
      typeof row.latest_checkpoint_ref_json === "string" &&
      row.latest_checkpoint_ref_json.trim().length > 0
        ? row.latest_checkpoint_ref_json
        : null;

    const advanced =
      latestRef !== null && (startRef === null || !sameCheckpointRef(startRef, latestRef));
    if (advanced) {
      return {
        kind: "committed",
        runId: row.run_id,
        checkpointBlobId: parseCheckpointBlobId(latestRef),
      };
    }

    const summary = typeof row.result === "string" ? row.result.trim() : "";
    if (summary.length > 0) {
      return {
        kind: "uncommitted",
        runId: row.run_id,
        summary,
        checkpointBlobId: parseCheckpointBlobId(latestRef ?? startRef),
      };
    }
    return null;
  } catch {
    return null;
  } finally {
    try {
      db?.close();
    } catch {
      // Ignore close errors on read-only handle.
    }
  }
}
