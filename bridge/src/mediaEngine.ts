import { execFile } from "node:child_process";
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";

import { ensurePrivateDir, readTuiSettingsJson, resolveTuiPaths } from "./tuiProviderHost.ts";

const execFileAsync = promisify(execFile);

export type NativeMediaKind =
  | "image"
  | "compare"
  | "video"
  | "audio"
  | "pdf"
  | "mermaid"
  | "html";

export interface ShowMediaInput {
  readonly kind?: string | undefined;
  readonly path?: string | undefined;
  readonly before?: string | undefined;
  readonly after?: string | undefined;
  readonly content?: string | undefined;
  readonly title?: string | undefined;
  readonly size?: string | undefined;
  readonly page?: number | undefined;
  readonly cwd?: string | undefined;
  /** Whether an HTML page may use the network. No one approves `show_media`, so by default it may not. */
  readonly network?: boolean | undefined;
}

export interface MermaidStyledSpan {
  readonly text: string;
  readonly role: "border" | "text" | "edge" | "edgeLabel" | "title" | "none";
  readonly stroke?: string | undefined;
  readonly color?: string | undefined;
  readonly fill?: string | undefined;
  readonly bold?: boolean | undefined;
}

export interface MermaidStyledArt {
  readonly plain: ReadonlyArray<string>;
  readonly styled: ReadonlyArray<ReadonlyArray<MermaidStyledSpan>>;
  readonly kind?: string | undefined;
}

export interface NativeMediaSlotMeta {
  readonly slot_id: number;
  readonly kind: "image" | "compare" | "video" | "audio" | "pdf" | "mermaid";
  readonly cols: number;
  readonly rows: number;
  readonly png?: string | undefined;
  readonly frames_dir?: string | undefined;
  readonly fps?: number | undefined;
  readonly duration?: number | undefined;
  readonly views?: ReadonlyArray<string> | undefined;
  readonly pages?: ReadonlyArray<string> | undefined;
  readonly page_idx?: number | undefined;
  readonly page_count?: number | undefined;
  readonly text_lines?: ReadonlyArray<string> | undefined;
  readonly styled_lines?: ReadonlyArray<ReadonlyArray<MermaidStyledSpan>> | undefined;
  readonly diagram_kind?: string | undefined;
  readonly title?: string | undefined;
  readonly source?: string | undefined;
  readonly before?: string | undefined;
  readonly orig_width?: number | undefined;
  readonly orig_height?: number | undefined;
}

export interface ShowMediaResult {
  readonly slot: NativeMediaSlotMeta;
  readonly markdown: string;
  readonly summary: string;
}

const IMAGE_EXTS = new Set([
  ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".tif", ".tiff", ".avif", ".svg",
]);
const VIDEO_EXTS = new Set([".mp4", ".webm", ".mov", ".mkv", ".m4v", ".avi", ".mpeg", ".mpg"]);
const AUDIO_EXTS = new Set([".wav", ".mp3", ".ogg", ".flac", ".m4a", ".aac", ".opus"]);
const PDF_EXTS = new Set([".pdf"]);
const MERMAID_EXTS = new Set([".mmd", ".mermaid"]);
const HTML_EXTS = new Set([".html", ".htm"]);

const MAX_VIDEO_FRAMES = 180;
const MAX_PDF_PAGES = 30;
const DEFAULT_MAX_DISPLAY_IMAGE_EDGE = 1200;
const DEFAULT_MAX_DISPLAY_IMAGE_BYTES = 600 * 1024;
const DEFAULT_VIDEO_PREVIEW_FPS = 6;
const DEFAULT_MAX_VIDEO_FRAME_BYTES = 64 * 1024;
const MAX_VIDEO_FRAME_WIDTH = 384;
const CELL_ASPECT = 0.5; // Approximate cell width / cell height (e.g., 10px x 20px)

interface MediaBudgetConfig {
  readonly maxImageBytes: number;
  readonly maxImageEdgePx: number;
  readonly videoPreviewFps: number;
  readonly maxVideoFrameBytes: number;
}

function readMediaBudgetConfig(): MediaBudgetConfig {
  let maxImageBytes = DEFAULT_MAX_DISPLAY_IMAGE_BYTES;
  let maxImageEdgePx = DEFAULT_MAX_DISPLAY_IMAGE_EDGE;
  let videoPreviewFps = DEFAULT_VIDEO_PREVIEW_FPS;
  let maxVideoFrameBytes = DEFAULT_MAX_VIDEO_FRAME_BYTES;
  const raw = readTuiSettingsJson(resolveTuiPaths().configDir);
  if (typeof raw.media_max_png_kb === "number" && Number.isFinite(raw.media_max_png_kb)) {
    maxImageBytes = Math.round(Math.min(1500, Math.max(60, raw.media_max_png_kb))) * 1024;
  }
  if (typeof raw.media_max_edge_px === "number" && Number.isFinite(raw.media_max_edge_px)) {
    maxImageEdgePx = Math.round(Math.min(2048, Math.max(400, raw.media_max_edge_px)));
  }
  if (typeof raw.video_preview_fps === "number" && Number.isFinite(raw.video_preview_fps)) {
    videoPreviewFps = Math.round(Math.min(12, Math.max(2, raw.video_preview_fps)));
  }
  if (typeof raw.video_max_frame_kb === "number" && Number.isFinite(raw.video_max_frame_kb)) {
    maxVideoFrameBytes = Math.round(Math.min(180, Math.max(24, raw.video_max_frame_kb))) * 1024;
  }
  return { maxImageBytes, maxImageEdgePx, videoPreviewFps, maxVideoFrameBytes };
}

export const SHOW_MEDIA_TOOL_DEFINITION = {
  name: "show_media",
  description:
    "Render media inline in eixo (image, compare, video, audio, pdf, mermaid, html). " +
    "Paste the returned ⟦media:<id>⟧ marker verbatim on its own line.",
  inputSchema: {
    type: "object",
    properties: {
      kind: {
        type: "string",
        enum: ["image", "compare", "video", "audio", "pdf", "mermaid", "html"],
        description: "Optional; auto-detected from path, before/after, or content.",
      },
      path: {
        type: "string",
        description: "File path (image, video, audio, PDF, .mmd, .html).",
      },
      before: {
        type: "string",
        description: "Before image path (kind='compare').",
      },
      after: {
        type: "string",
        description: "After image path (kind='compare').",
      },
      content: {
        type: "string",
        description: "Raw Mermaid code or HTML markup.",
      },
      title: {
        type: "string",
        description: "Optional caption.",
      },
      size: {
        type: "string",
        enum: ["small", "medium", "large", "full"],
        description: "Display size (default: medium).",
      },
      page: {
        type: "integer",
        minimum: 1,
        description: "1-based PDF start page.",
      },
    },
  },
} as const;

function nativeMediaRootDir(): string {
  const uid = typeof process.getuid === "function" ? process.getuid() : 1000;
  // Not `os.tmpdir()`: the TUI looks here, whatever TMPDIR is. macOS always sets one.
  return NodePath.join("/tmp", `eixo-media-${uid}`);
}

const DEFAULT_MEDIA_TEMP_MAX_AGE_MS = 24 * 60 * 60 * 1000; // 24h
const DEFAULT_MEDIA_TEMP_MAX_BYTES = 100 * 1024 * 1024; // 100 MB
const MEDIA_TEMP_PROTECT_RECENT_MS = 5 * 60 * 1000; // never evict active media touched within 5m
const MEDIA_TEMP_PRUNE_INTERVAL_MS = 10 * 60 * 1000;
let lastMediaPruneMs = 0;

function entryDiskUsage(targetPath: string): { bytes: number; mtimeMs: number } {
  try {
    const st = NodeFS.lstatSync(targetPath);
    if (st.isSymbolicLink() || !st.isDirectory()) {
      return { bytes: st.size, mtimeMs: st.mtimeMs };
    }
    let bytes = 0;
    let mtimeMs = st.mtimeMs;
    const stack = [targetPath];
    while (stack.length > 0) {
      const dir = stack.pop()!;
      let ents: Array<NodeFS.Dirent>;
      try {
        ents = NodeFS.readdirSync(dir, { withFileTypes: true });
      } catch {
        continue;
      }
      for (const ent of ents) {
        const p = NodePath.join(dir, ent.name);
        try {
          const cst = NodeFS.lstatSync(p);
          if (cst.mtimeMs > mtimeMs) mtimeMs = cst.mtimeMs;
          if (!cst.isSymbolicLink() && cst.isDirectory()) stack.push(p);
          else bytes += cst.size;
        } catch {}
      }
    }
    return { bytes, mtimeMs };
  } catch {
    return { bytes: 0, mtimeMs: 0 };
  }
}

/**
 * Evicts expired or over-budget cached media artifacts under `/tmp/eixo-media-<uid>`
 * while protecting recently-touched items (<= 5 min) so active TUI slots stay intact.
 */
export function pruneNativeMediaTempDir(
  rootDir = nativeMediaRootDir(),
  opts?: {
    readonly maxAgeMs?: number;
    readonly maxBytes?: number;
    readonly protectRecentMs?: number;
    readonly nowMs?: number;
  },
): { readonly removedEntries: number; readonly reclaimedBytes: number; readonly remainingBytes: number } {
  const rootStat = NodeFS.lstatSync(rootDir, { throwIfNoEntry: false });
  if (!rootStat) {
    return { removedEntries: 0, reclaimedBytes: 0, remainingBytes: 0 };
  }
  // Never follow a symlinked root or prune someone else's folder.
  ensurePrivateDir(rootDir);
  const uid = typeof process.getuid === "function" ? process.getuid() : undefined;
  const nowMs = opts?.nowMs ?? Date.now();
  const maxAgeMs = opts?.maxAgeMs ?? DEFAULT_MEDIA_TEMP_MAX_AGE_MS;
  const maxBytes = opts?.maxBytes ?? DEFAULT_MEDIA_TEMP_MAX_BYTES;
  const protectRecentMs = opts?.protectRecentMs ?? MEDIA_TEMP_PROTECT_RECENT_MS;

  const candidates: Array<{ path: string; bytes: number; mtimeMs: number; removable: boolean }> = [];
  const collectDir = (dir: string) => {
    const dirStat = NodeFS.lstatSync(dir, { throwIfNoEntry: false });
    if (!dirStat || dirStat.isSymbolicLink() || !dirStat.isDirectory()) return;
    if (uid !== undefined && dirStat.uid !== uid) return;
    let ents: Array<NodeFS.Dirent>;
    try {
      ents = NodeFS.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const ent of ents) {
      if (ent.name === "next_slot_id") continue;
      const full = NodePath.join(dir, ent.name);
      const entStat = NodeFS.lstatSync(full, { throwIfNoEntry: false });
      if (!entStat) continue;
      // Top-level subdirs (`slots/`, `images/`, `frames/`, ...) are containers: evict their children individually.
      // Never follow symlinked containers.
      if (dir === rootDir && !entStat.isSymbolicLink() && entStat.isDirectory()) {
        collectDir(full);
        continue;
      }
      const usage = entryDiskUsage(full);
      candidates.push({
        path: full,
        bytes: usage.bytes,
        mtimeMs: usage.mtimeMs,
        removable: nowMs - usage.mtimeMs >= protectRecentMs,
      });
    }
  };
  collectDir(rootDir);

  let removedEntries = 0;
  let reclaimedBytes = 0;
  const kept: typeof candidates = [];

  for (const c of candidates) {
    if (c.removable && nowMs - c.mtimeMs > maxAgeMs) {
      try {
        NodeFS.rmSync(c.path, { recursive: true, force: true });
        removedEntries += 1;
        reclaimedBytes += c.bytes;
        continue;
      } catch {}
    }
    kept.push(c);
  }

  let totalBytes = kept.reduce((acc, c) => acc + c.bytes, 0);
  if (totalBytes > maxBytes) {
    kept.sort((a, b) => a.mtimeMs - b.mtimeMs);
    for (const c of kept) {
      if (totalBytes <= maxBytes) break;
      if (!c.removable) continue;
      try {
        NodeFS.rmSync(c.path, { recursive: true, force: true });
        removedEntries += 1;
        reclaimedBytes += c.bytes;
        totalBytes -= c.bytes;
      } catch {}
    }
  }
  return { removedEntries, reclaimedBytes, remainingBytes: Math.max(0, totalBytes) };
}

export function maybePruneNativeMediaTempDir(rootDir = nativeMediaRootDir()): void {
  const now = Date.now();
  if (now - lastMediaPruneMs < MEDIA_TEMP_PRUNE_INTERVAL_MS) return;
  lastMediaPruneMs = now;
  try {
    pruneNativeMediaTempDir(rootDir, { nowMs: now });
  } catch {}
}

function ensureDir(dir: string): void {
  ensurePrivateDir(dir);
}

/** Rejects ImageMagick coder/modifier/option prefixes (`:`, `[`, `]`, leading `-` or `@`). */
export function isSafeMagickPath(filePath: string): boolean {
  return filePath.length > 0 && !/^[-@]/u.test(filePath) && !/[:[\]]/u.test(filePath);
}

function touchPath(p: string): void {
  try {
    const now = new Date();
    NodeFS.utimesSync(p, now, now);
  } catch {}
}

function scratchSiblingPath(finalPath: string): string {
  const ext = NodePath.extname(finalPath);
  const stem = ext ? finalPath.slice(0, -ext.length) : finalPath;
  return `${stem}.${process.pid}.${NodeCrypto.randomBytes(4).toString("hex")}.partial${ext}`;
}

/**
 * Fills a single cache file via a sibling scratch path + atomic rename, so killed or timed-out
 * renders never poison the cache with a truncated/0-byte file.
 */
export async function renderCachedFile(
  finalPath: string,
  render: (tmpPath: string) => Promise<void>,
  isValid: (path: string) => boolean = (p) => NodeFS.existsSync(p) && NodeFS.statSync(p).size > 0,
): Promise<boolean> {
  if (isValid(finalPath)) {
    touchPath(finalPath);
    return true;
  }
  const tmpPath = scratchSiblingPath(finalPath);
  try {
    await render(tmpPath);
    if (!isValid(tmpPath)) return false;
    try {
      NodeFS.chmodSync(tmpPath, 0o600);
    } catch {}
    NodeFS.renameSync(tmpPath, finalPath);
    return true;
  } finally {
    try {
      NodeFS.rmSync(tmpPath, { force: true });
    } catch {}
  }
}

/**
 * Fills a cache directory via a scratch dir + rename, so a render that failed, timed out or was killed
 * halfway is retried next time instead of being served as complete.
 */
async function renderCachedDir(
  finalDir: string,
  render: (dir: string) => Promise<void>,
  isValid: (dir: string) => boolean = (dir) => NodeFS.readdirSync(dir).length > 0,
): Promise<void> {
  if (NodeFS.existsSync(finalDir)) {
    const existingStat = NodeFS.lstatSync(finalDir, { throwIfNoEntry: false });
    if (existingStat && !existingStat.isSymbolicLink() && existingStat.isDirectory() && isValid(finalDir)) {
      touchPath(finalDir);
      return;
    }
    NodeFS.rmSync(finalDir, { recursive: true, force: true });
  }
  ensureDir(NodePath.dirname(finalDir));
  const scratch = `${finalDir}.${process.pid}.${NodeCrypto.randomBytes(4).toString("hex")}.partial`;
  ensureDir(scratch);
  try {
    await render(scratch);
    try {
      NodeFS.renameSync(scratch, finalDir);
    } catch (err) {
      // A concurrent render of the same source may have finished first.
      if (!NodeFS.existsSync(finalDir) || !isValid(finalDir)) throw err;
    }
  } finally {
    NodeFS.rmSync(scratch, { recursive: true, force: true });
  }
}

function allocateSlotId(rootDir: string): number {
  const slotsDir = NodePath.join(rootDir, "slots");
  ensureDir(slotsDir);
  const counterFile = NodePath.join(rootDir, "next_slot_id");
  let nextId = 1;
  try {
    const raw = NodeFS.readFileSync(counterFile, "utf8").trim();
    const parsed = Number.parseInt(raw, 10);
    if (Number.isFinite(parsed) && parsed >= 1 && parsed < 65000) {
      nextId = parsed;
    }
  } catch {
    // Scan existing slots if counter missing.
    try {
      for (const f of NodeFS.readdirSync(slotsDir)) {
        const m = /^(\d+)\.json$/u.exec(f);
        if (m?.[1]) {
          const n = Number.parseInt(m[1], 10);
          if (n >= nextId) nextId = n + 1;
        }
      }
    } catch {}
  }
  const allocated = nextId;
  const bumped = allocated >= 65000 ? 1 : allocated + 1;
  const tmp = `${counterFile}.${process.pid}.${Date.now()}.tmp`;
  NodeFS.writeFileSync(tmp, `${bumped}\n`, { encoding: "utf8", mode: 0o600 });
  NodeFS.chmodSync(tmp, 0o600);
  NodeFS.renameSync(tmp, counterFile);
  return allocated;
}

function writeSlotMeta(rootDir: string, meta: NativeMediaSlotMeta): void {
  const slotsDir = NodePath.join(rootDir, "slots");
  ensureDir(slotsDir);
  const target = NodePath.join(slotsDir, `${meta.slot_id}.json`);
  const tmp = `${target}.${process.pid}.${Date.now()}.tmp`;
  NodeFS.writeFileSync(tmp, JSON.stringify(meta, null, 2), { encoding: "utf8", mode: 0o600 });
  NodeFS.chmodSync(tmp, 0o600);
  NodeFS.renameSync(tmp, target);
}

function resolveUserPath(rawPath: string, cwd?: string): string {
  let cleaned = rawPath.trim();
  if (cleaned.startsWith("file://")) {
    try {
      cleaned = fileURLToPath(cleaned);
    } catch {
      cleaned = cleaned.slice("file://".length);
    }
  }
  if (cleaned.startsWith("~/")) {
    cleaned = NodePath.join(NodeOS.homedir(), cleaned.slice(2));
  }
  if (!NodePath.isAbsolute(cleaned) && cwd) {
    cleaned = NodePath.resolve(cwd, cleaned);
  }
  return cleaned;
}

function hashKey(parts: ReadonlyArray<string>): string {
  const h = NodeCrypto.createHash("sha256");
  for (const p of parts) {
    h.update(p);
    h.update("\0");
  }
  return h.digest("hex").slice(0, 16);
}

function fileFingerprint(filePath: string): string {
  const st = NodeFS.statSync(filePath);
  return `${filePath}:${st.size}:${Math.trunc(st.mtimeMs)}`;
}

function sizeLimits(size?: string): { maxCols: number; maxRows: number } {
  switch (size) {
    case "small":
      return { maxCols: 44, maxRows: 10 };
    case "large":
      return { maxCols: 88, maxRows: 22 };
    case "full":
      return { maxCols: 112, maxRows: 26 };
    default:
      return { maxCols: 68, maxRows: 16 };
  }
}

export function fitCells(width: number, height: number, size?: string): { cols: number; rows: number } {
  const { maxCols, maxRows } = sizeLimits(size);
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    return { cols: Math.min(maxCols, 56), rows: Math.min(maxRows, 14) };
  }
  // Effective visual ratio in terminal cells: cols * CELL_ASPECT / rows ≈ width / height
  const aspectInCells = (width / height) / CELL_ASPECT;
  let cols = maxCols;
  let rows = Math.round(cols / aspectInCells);
  if (rows > maxRows) {
    rows = maxRows;
    cols = Math.round(rows * aspectInCells);
  }
  cols = Math.max(16, Math.min(maxCols, cols));
  rows = Math.max(4, Math.min(maxRows, rows));
  return { cols, rows };
}

function formatMarkers(slotId: number, caption?: string): string {
  const lines: Array<string> = [];
  if (caption) {
    lines.push(`**${caption}**`);
  }
  lines.push(`⟦media:${slotId}⟧`);
  return lines.join("\n");
}

function readPngDimensions(filePath: string): { width: number; height: number } | null {
  try {
    const fd = NodeFS.openSync(filePath, "r");
    try {
      const buf = Buffer.allocUnsafe(24);
      const n = NodeFS.readSync(fd, buf, 0, 24, 0);
      if (n >= 24 && buf.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))) {
        return { width: buf.readUInt32BE(16), height: buf.readUInt32BE(20) };
      }
    } finally {
      NodeFS.closeSync(fd);
    }
  } catch {}
  return null;
}

export async function probeMediaDimensions(filePath: string): Promise<{ width: number; height: number; duration: number; fps: number }> {
  const pngDims = readPngDimensions(filePath);
  if (pngDims) {
    return { width: pngDims.width, height: pngDims.height, duration: 0, fps: 0 };
  }
  try {
    const { stdout } = await execFileAsync(
      "ffprobe",
      ["-v", "error", "-protocol_whitelist", "file,pipe", "-print_format", "json", "-show_streams", "-show_format", filePath],
      { timeout: 10_000, maxBuffer: 2 * 1024 * 1024 },
    );
    const data = JSON.parse(stdout) as {
      streams?: Array<{
        codec_type?: string;
        width?: number;
        height?: number;
        avg_frame_rate?: string;
        r_frame_rate?: string;
        duration?: string;
      }>;
      format?: { duration?: string };
    };
    const vStream = data.streams?.find((s) => s.codec_type === "video");
    const aStream = data.streams?.find((s) => s.codec_type === "audio");
    const width = vStream?.width ?? 0;
    const height = vStream?.height ?? 0;
    let fps = 0;
    const rateStr = vStream?.avg_frame_rate || vStream?.r_frame_rate || "";
    if (rateStr.includes("/")) {
      const [num, den] = rateStr.split("/").map(Number);
      if (num && den && den > 0) fps = num / den;
    } else if (rateStr) {
      fps = Number(rateStr) || 0;
    }
    const durRaw = Number(data.format?.duration ?? vStream?.duration ?? aStream?.duration ?? 0);
    const duration = Number.isFinite(durRaw) && durRaw > 0 ? durRaw : 0;
    return { width, height, duration, fps };
  } catch {
    return { width: 0, height: 0, duration: 0, fps: 0 };
  }
}

export function inferMediaKind(input: ShowMediaInput): NativeMediaKind {
  const k = input.kind?.trim().toLowerCase();
  if (k === "image" || k === "compare" || k === "video" || k === "audio" || k === "pdf" || k === "mermaid" || k === "html") {
    return k;
  }
  if (input.before && input.after) {
    return "compare";
  }
  if (input.path) {
    const ext = NodePath.extname(input.path.trim()).toLowerCase();
    if (IMAGE_EXTS.has(ext)) return "image";
    if (VIDEO_EXTS.has(ext)) return "video";
    if (AUDIO_EXTS.has(ext)) return "audio";
    if (PDF_EXTS.has(ext)) return "pdf";
    if (MERMAID_EXTS.has(ext)) return "mermaid";
    if (HTML_EXTS.has(ext)) return "html";
  }
  if (input.content) {
    const t = input.content.trim().toLowerCase();
    if (t.startsWith("<!doctype") || t.startsWith("<html") || t.startsWith("<div") || t.startsWith("<svg")) {
      return "html";
    }
    return "mermaid";
  }
  throw new Error("Could not infer media kind. Provide 'kind' or a valid 'path' / 'before'+'after' / 'content'.");
}

function candidateImageEdges(maxEdge: number): Array<number> {
  const cap = Math.max(400, Math.min(2048, Math.round(maxEdge)));
  const out = [cap];
  for (const e of [1200, 1024, 864, 720, 560, 440]) {
    if (e < cap) out.push(e);
  }
  return out;
}

async function compactPngToByteBudget(
  srcPath: string,
  outPng: string,
  maxBytes = readMediaBudgetConfig().maxImageBytes,
  maxEdge = readMediaBudgetConfig().maxImageEdgePx,
): Promise<boolean> {
  const edges = candidateImageEdges(maxEdge);

  // 1) Crisp ImageMagick 256-color PNG8 (no spatial blur denoiser, matching `agy` `syw_core.py`).
  let magickWorked = false;
  if (isSafeMagickPath(srcPath) && isSafeMagickPath(outPng)) {
    for (const edge of edges) {
      try {
        await execFileAsync(
          "magick",
          [`${srcPath}[0]`, "-auto-orient", "+repage", "-strip", "-resize", `${edge}x${edge}>`, "-colors", "256", `PNG8:${outPng}`],
          { timeout: 25_000 },
        );
        magickWorked = true;
        if (NodeFS.existsSync(outPng) && NodeFS.statSync(outPng).size <= maxBytes) {
          return true;
        }
      } catch {
        break;
      }
    }
  }
  if (magickWorked && NodeFS.existsSync(outPng)) {
    return true;
  }

  // 2) Fallback: sharp Lanczos + 256-color sierra2_4a palette via ffmpeg (no hqdn3d blur).
  for (const edge of edges) {
    const fc =
      `scale='min(${edge},iw)':'min(${edge},ih)':force_original_aspect_ratio=decrease:flags=lanczos,` +
      `split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=single[p];[s1][p]paletteuse=dither=sierra2_4a`;
    try {
      await execFileAsync(
        "ffmpeg",
        ["-y", "-v", "error", "-protocol_whitelist", "file,pipe", "-i", srcPath, "-filter_complex", fc, "-compression_level", "9", "-frames:v", "1", "-update", "1", outPng],
        { timeout: 25_000 },
      );
      if (NodeFS.existsSync(outPng) && NodeFS.statSync(outPng).size <= maxBytes) {
        return true;
      }
    } catch {
      break;
    }
  }
  return NodeFS.existsSync(outPng);
}

async function ensureCompactDisplayPng(
  srcPath: string,
  outDir: string,
  origInfo: { width: number; height: number },
  maxBytes = readMediaBudgetConfig().maxImageBytes,
  maxEdge = readMediaBudgetConfig().maxImageEdgePx,
): Promise<string> {
  const ext = NodePath.extname(srcPath).toLowerCase();
  ensureDir(outDir);
  const fp = fileFingerprint(srcPath);
  const st = NodeFS.statSync(srcPath);
  const maxDim = Math.max(origInfo.width, origInfo.height);
  const needsCompact =
    ext !== ".png" ||
    st.size > maxBytes ||
    maxDim > maxEdge;

  if (!needsCompact) {
    return srcPath;
  }

  const outPng = NodePath.join(outDir, `${hashKey([fp, "compact-v4", String(maxBytes), String(maxEdge)])}.png`);
  if (NodeFS.existsSync(outPng) && NodeFS.statSync(outPng).size > 0 && NodeFS.statSync(outPng).size <= maxBytes) {
    touchPath(outPng);
    return outPng;
  }

  let inputForCompact = srcPath;
  if (ext === ".svg") {
    const svgRaster = NodePath.join(outDir, `${hashKey([fp, "svg", String(maxEdge)])}.png`);
    const ok = await renderCachedFile(svgRaster, async (tmpSvg) => {
      try {
        await execFileAsync("rsvg-convert", ["-w", String(maxEdge), "-o", tmpSvg, srcPath], {
          timeout: 15_000,
        });
      } catch {
        if (isSafeMagickPath(srcPath) && isSafeMagickPath(tmpSvg)) {
          try {
            await execFileAsync(
              "magick",
              ["-background", "none", srcPath, "-resize", `${maxEdge}x${maxEdge}>`, tmpSvg],
              { timeout: 15_000 },
            );
          } catch {}
        }
      }
    });
    if (ok) inputForCompact = svgRaster;
  }

  const ok = await renderCachedFile(
    outPng,
    async (tmpPng) => {
      await compactPngToByteBudget(inputForCompact, tmpPng, maxBytes, maxEdge);
    },
    (p) => NodeFS.existsSync(p) && NodeFS.statSync(p).size > 0,
  );
  if (ok) {
    return outPng;
  }

  return inputForCompact;
}

async function prepareImage(rootDir: string, input: ShowMediaInput): Promise<ShowMediaResult> {
  if (!input.path) throw new Error("show_media(image) requires 'path'.");
  const abs = resolveUserPath(input.path, input.cwd);
  if (!NodeFS.existsSync(abs)) throw new Error(`Image file not found: ${abs}`);

  const origInfo = await probeMediaDimensions(abs);
  const imgPath = await ensureCompactDisplayPng(abs, NodePath.join(rootDir, "images"), origInfo);
  const dispInfo = imgPath === abs ? origInfo : await probeMediaDimensions(imgPath);
  const w = origInfo.width || dispInfo.width;
  const h = origInfo.height || dispInfo.height;
  const { cols, rows } = fitCells(w, h, input.size);
  const slotId = allocateSlotId(rootDir);
  const title = input.title?.trim() || NodePath.basename(abs);
  const slot: NativeMediaSlotMeta = {
    slot_id: slotId,
    kind: "image",
    cols,
    rows,
    png: imgPath,
    title,
    source: abs,
    orig_width: w || undefined,
    orig_height: h || undefined,
  };
  writeSlotMeta(rootDir, slot);
  return {
    slot,
    markdown: formatMarkers(slotId, title),
    summary: `Prepared native image slot #${slotId} '${title}' (${w}x${h}${imgPath !== abs ? ", compacted preview; open uses original" : ""}).`,
  };
}

async function prepareCompare(rootDir: string, input: ShowMediaInput): Promise<ShowMediaResult> {
  if (!input.before || !input.after) {
    throw new Error("show_media(compare) requires both 'before' and 'after' image paths.");
  }
  const beforeAbs = resolveUserPath(input.before, input.cwd);
  const afterAbs = resolveUserPath(input.after, input.cwd);
  if (!NodeFS.existsSync(beforeAbs)) throw new Error(`Before image not found: ${beforeAbs}`);
  if (!NodeFS.existsSync(afterAbs)) throw new Error(`After image not found: ${afterAbs}`);

  const beforeOrigInfo = await probeMediaDimensions(beforeAbs);
  const afterOrigInfo = await probeMediaDimensions(afterAbs);
  const beforePng = await ensureCompactDisplayPng(beforeAbs, NodePath.join(rootDir, "images"), beforeOrigInfo);
  const afterPng = await ensureCompactDisplayPng(afterAbs, NodePath.join(rootDir, "images"), afterOrigInfo);
  const cmpDir = NodePath.join(rootDir, "compare");
  ensureDir(cmpDir);
  const sidePath = NodePath.join(cmpDir, `${hashKey([fileFingerprint(beforePng), fileFingerprint(afterPng)])}.png`);

  const ok = await renderCachedFile(sidePath, async (tmpSide) => {
    const infoB = await probeMediaDimensions(beforePng);
    const infoA = await probeMediaDimensions(afterPng);
    const targetH = Math.min(800, Math.max(240, Math.max(infoB.height || 480, infoA.height || 480)));
    // Scale both images to targetH and stack horizontally with a 6px dark divider, then palette-quantize cleanly.
    const filter = `[0:v]scale=-2:${targetH}:flags=lanczos[l];[1:v]scale=-2:${targetH}:flags=lanczos[r];color=c=#334155:s=6x${targetH}[sep];[l][sep][r]hstack=inputs=3,split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=single[p];[s1][p]paletteuse=dither=sierra2_4a`;
    await execFileAsync(
      "ffmpeg",
      ["-y", "-v", "error", "-protocol_whitelist", "file,pipe", "-i", beforePng, "-i", afterPng, "-filter_complex", filter, "-compression_level", "9", "-frames:v", "1", "-update", "1", tmpSide],
      { timeout: 20_000 },
    );
    if (NodeFS.existsSync(tmpSide) && NodeFS.statSync(tmpSide).size > readMediaBudgetConfig().maxImageBytes) {
      const compactSide = scratchSiblingPath(sidePath);
      try {
        if (await compactPngToByteBudget(tmpSide, compactSide)) {
          NodeFS.renameSync(compactSide, tmpSide);
        }
      } finally {
        try {
          NodeFS.rmSync(compactSide, { force: true });
        } catch {}
      }
    }
  });
  if (!ok) {
    throw new Error(`Failed to render compare image for '${beforeAbs}' and '${afterAbs}'.`);
  }

  const sideInfo = await probeMediaDimensions(sidePath);
  const { cols, rows } = fitCells(sideInfo.width, sideInfo.height, input.size ?? "large");
  const slotId = allocateSlotId(rootDir);
  const title = input.title?.trim() || `${NodePath.basename(beforeAbs)} vs ${NodePath.basename(afterAbs)}`;
  const slot: NativeMediaSlotMeta = {
    slot_id: slotId,
    kind: "compare",
    cols,
    rows,
    png: sidePath,
    views: [sidePath, beforePng, afterPng],
    title,
    source: afterAbs,
    before: beforeAbs,
    orig_width: sideInfo.width || undefined,
    orig_height: sideInfo.height || undefined,
  };
  writeSlotMeta(rootDir, slot);
  return {
    slot,
    markdown: formatMarkers(slotId, title),
    summary: `Prepared native before/after compare slot #${slotId} '${title}' (Side-by-Side / Before / After tabs + Open original).`,
  };
}

async function prepareVideo(rootDir: string, input: ShowMediaInput): Promise<ShowMediaResult> {
  if (!input.path) throw new Error("show_media(video) requires 'path'.");
  const abs = resolveUserPath(input.path, input.cwd);
  if (!NodeFS.existsSync(abs)) throw new Error(`Video file not found: ${abs}`);

  const budget = readMediaBudgetConfig();
  const info = await probeMediaDimensions(abs);
  const duration = info.duration > 0 ? info.duration : 4.0;
  const maxByFrameCap = Math.max(2, Math.floor(MAX_VIDEO_FRAMES / Math.max(duration, 1.0)));
  const targetFps = Math.max(2, Math.min(budget.videoPreviewFps, maxByFrameCap));
  const framesDir = NodePath.join(
    rootDir,
    "frames",
    hashKey([fileFingerprint(abs), "pal96-v2", String(targetFps), String(budget.maxVideoFrameBytes)]),
  );
  const readFrames = (dir: string) =>
    NodeFS.readdirSync(dir)
      .filter((f) => f.startsWith("frame_") && f.endsWith(".png"))
      .sort();

  await renderCachedDir(framesDir, async (dir) => {
    const extractWithProfile = async (width: number, colors: number) => {
      for (const f of readFrames(dir)) NodeFS.rmSync(NodePath.join(dir, f), { force: true });
      const fc =
        `fps=${targetFps},scale='min(${width},iw)':-2:flags=lanczos,hqdn3d=2:1.5:3:2,` +
        `split[s0][s1];[s0]palettegen=max_colors=${colors}:stats_mode=diff[p];` +
        `[s1][p]paletteuse=dither=bayer:bayer_scale=3`;
      await execFileAsync(
        "ffmpeg",
        [
          "-y", "-v", "error",
          "-protocol_whitelist", "file,pipe",
          "-i", abs,
          "-filter_complex", fc,
          "-compression_level", "9",
          "-frames:v", String(MAX_VIDEO_FRAMES),
          NodePath.join(dir, "frame_%04d.png"),
        ],
        { timeout: 60_000 },
      );
      return readFrames(dir);
    };

    let extracted = await extractWithProfile(MAX_VIDEO_FRAME_WIDTH, 96);
    if (extracted.length > 0) {
      const sampleIdx = Math.min(extracted.length - 1, Math.floor(extracted.length / 2));
      const sampleSize = NodeFS.statSync(NodePath.join(dir, extracted[sampleIdx]!)).size;
      if (sampleSize > budget.maxVideoFrameBytes) {
        // Second pass for high-motion noisy footage so every frame fits comfortably over SSH/Wi-Fi.
        extracted = await extractWithProfile(288, 64);
      }
    }
    if (extracted.length === 0) {
      throw new Error(`ffmpeg extracted 0 frames from video: ${abs}`);
    }
  }, (dir) => readFrames(dir).length > 0);
  const frames = readFrames(framesDir);

  const firstFrame = NodePath.join(framesDir, frames[0]!);
  const fInfo = await probeMediaDimensions(firstFrame);
  const { cols, rows } = fitCells(fInfo.width || info.width, fInfo.height || info.height, input.size);
  const slotId = allocateSlotId(rootDir);
  const title = input.title?.trim() || NodePath.basename(abs);
  const slot: NativeMediaSlotMeta = {
    slot_id: slotId,
    kind: "video",
    cols,
    rows,
    png: firstFrame,
    frames_dir: framesDir,
    fps: targetFps,
    duration: Number(duration.toFixed(2)),
    title,
    source: abs,
    orig_width: info.width || fInfo.width || undefined,
    orig_height: info.height || fInfo.height || undefined,
  };
  writeSlotMeta(rootDir, slot);
  return {
    slot,
    markdown: formatMarkers(slotId, title),
    summary: `Prepared native low-bandwidth video slot #${slotId} '${title}' (${frames.length} palette-compressed frames @ ${targetFps}fps, ${duration.toFixed(1)}s; Open plays original).`,
  };
}

async function prepareAudio(rootDir: string, input: ShowMediaInput): Promise<ShowMediaResult> {
  if (!input.path) throw new Error("show_media(audio) requires 'path'.");
  const abs = resolveUserPath(input.path, input.cwd);
  if (!NodeFS.existsSync(abs)) throw new Error(`Audio file not found: ${abs}`);

  const info = await probeMediaDimensions(abs);
  const duration = info.duration > 0 ? info.duration : 0;
  const audioDir = NodePath.join(rootDir, "audio");
  ensureDir(audioDir);
  const wavePath = NodePath.join(audioDir, `${hashKey([fileFingerprint(abs)])}.png`);

  const ok = await renderCachedFile(wavePath, async (tmpWave) => {
    const filter = "color=c=#0f172a:s=840x180[bg];[0:a]showwavespic=s=820x156:colors=#38bdf8|#a855f7:split_channels=1[fg];[bg][fg]overlay=10:12";
    await execFileAsync(
      "ffmpeg",
      ["-y", "-v", "error", "-protocol_whitelist", "file,pipe", "-i", abs, "-filter_complex", filter, "-frames:v", "1", "-update", "1", tmpWave],
      { timeout: 20_000 },
    );
  });
  if (!ok) {
    throw new Error(`Failed to render audio waveform for '${abs}'.`);
  }

  const { cols, rows } = fitCells(840, 180, input.size ?? "medium");
  const slotId = allocateSlotId(rootDir);
  const title = input.title?.trim() || NodePath.basename(abs);
  const slot: NativeMediaSlotMeta = {
    slot_id: slotId,
    kind: "audio",
    cols,
    rows: Math.max(5, Math.min(rows, 9)),
    png: wavePath,
    duration: Number(duration.toFixed(2)),
    title,
    source: abs,
    orig_width: 840,
    orig_height: 180,
  };
  writeSlotMeta(rootDir, slot);
  return {
    slot,
    markdown: formatMarkers(slotId, title),
    summary: `Prepared native audio slot #${slotId} '${title}' (${duration.toFixed(1)}s, waveform + playback controls).`,
  };
}

async function preparePdf(rootDir: string, input: ShowMediaInput): Promise<ShowMediaResult> {
  if (!input.path) throw new Error("show_media(pdf) requires 'path'.");
  const abs = resolveUserPath(input.path, input.cwd);
  if (!NodeFS.existsSync(abs)) throw new Error(`PDF file not found: ${abs}`);

  const pdfDir = NodePath.join(rootDir, "pdf", hashKey([fileFingerprint(abs)]));
  const readPages = (dir: string) => {
    const pageNo = (f: string) => Number.parseInt(f.replace(/^page-|\.png$/gu, ""), 10) || 0;
    return NodeFS.readdirSync(dir)
      .filter((f) => /^page-\d+\.png$/u.test(f))
      .sort((a, b) => pageNo(a) - pageNo(b));
  };

  await renderCachedDir(pdfDir, async (dir) => {
    const budget = readMediaBudgetConfig();
    await execFileAsync(
      "pdftoppm",
      ["-png", "-r", "120", "-l", String(MAX_PDF_PAGES), "--", abs, NodePath.join(dir, "page")],
      { timeout: 30_000 },
    );
    const rendered = readPages(dir);
    if (rendered.length === 0) {
      throw new Error(`pdftoppm rendered 0 pages for PDF: ${abs}`);
    }
    for (const pf of rendered) {
      const full = NodePath.join(dir, pf);
      if (NodeFS.statSync(full).size > budget.maxImageBytes) {
        const tmpCompact = `${full}.compact.png`;
        if (await compactPngToByteBudget(full, tmpCompact, budget.maxImageBytes)) {
          NodeFS.renameSync(tmpCompact, full);
        }
      }
    }
  }, (dir) => readPages(dir).length > 0);
  const pageFiles = readPages(pdfDir);

  const pages = pageFiles.map((f) => NodePath.join(pdfDir, f));
  const requestedPage = typeof input.page === "number" && Number.isFinite(input.page) ? Math.trunc(input.page) : 1;
  const pageIdx = Math.max(0, Math.min(pages.length - 1, requestedPage - 1));
  const activePng = pages[pageIdx]!;
  const info = await probeMediaDimensions(activePng);
  const { cols, rows } = fitCells(info.width, info.height, input.size ?? "large");
  const slotId = allocateSlotId(rootDir);
  const title = input.title?.trim() || NodePath.basename(abs);
  const slot: NativeMediaSlotMeta = {
    slot_id: slotId,
    kind: "pdf",
    cols,
    rows,
    png: activePng,
    pages,
    page_idx: pageIdx,
    page_count: pages.length,
    title,
    source: abs,
    orig_width: info.width || undefined,
    orig_height: info.height || undefined,
  };
  writeSlotMeta(rootDir, slot);
  return {
    slot,
    markdown: formatMarkers(slotId, title),
    summary: `Prepared native PDF slot #${slotId} '${title}' (${pages.length} page(s), interactive Prev/Next controls).`,
  };
}

export async function renderMermaidStyled(source: string): Promise<MermaidStyledArt | null> {
  try {
    const normalized = source.replace(/"([^"\n]*)"/g, (m) => m.replace(/(^|[^\\])((?:\\\\)*)\\n/g, "$1$2<br/>"));
    const { diagramKind, render, resolveClassStyle } = await import("lovely-mermaid");
    const art = render(normalized);
    if (!art?.plain.length) return null;
    const styled: MermaidStyledSpan[][] = art.styled.map((row) =>
      row.map((span) => {
        const cls = resolveClassStyle(span.classes, art.classDefs);
        const out: {
          text: string;
          role: MermaidStyledSpan["role"];
          stroke?: string;
          color?: string;
          fill?: string;
          bold?: boolean;
        } = {
          text: span.text,
          role: span.role,
        };
        if (cls?.stroke) out.stroke = cls.stroke;
        if (cls?.color) out.color = cls.color;
        if (cls?.fill) out.fill = cls.fill;
        if (cls?.bold) out.bold = true;
        return out;
      }),
    );
    const kind = diagramKind(source) ?? undefined;
    return { plain: art.plain, styled, kind };
  } catch {
    return null;
  }
}

export async function renderMermaidUnicode(source: string): Promise<ReadonlyArray<string> | null> {
  const art = await renderMermaidStyled(source);
  return art?.plain.length ? art.plain : null;
}

async function prepareMermaid(rootDir: string, input: ShowMediaInput): Promise<ShowMediaResult> {
  let source = input.content ?? "";
  let srcPath: string | undefined;
  if (!source.trim() && input.path) {
    srcPath = resolveUserPath(input.path, input.cwd);
    if (!NodeFS.existsSync(srcPath)) throw new Error(`Mermaid file not found: ${srcPath}`);
    source = NodeFS.readFileSync(srcPath, "utf8");
  }
  if (!source.trim()) {
    throw new Error("show_media(mermaid) requires 'content' (Mermaid source) or 'path' (.mmd file).");
  }

  const art = await renderMermaidStyled(source);
  const textLines = art?.plain ?? source.trimEnd().split(/\r?\n/u);
  const cols = Math.max(24, Math.min(120, textLines.reduce((m, l) => Math.max(m, l.length), 0) + 4));
  const rows = Math.max(2, Math.min(30, textLines.length));
  const slotId = allocateSlotId(rootDir);
  const title = input.title?.trim() || (srcPath ? NodePath.basename(srcPath) : "Mermaid Diagram");
  const slot: NativeMediaSlotMeta = {
    slot_id: slotId,
    kind: "mermaid",
    cols,
    rows,
    text_lines: textLines,
    styled_lines: art?.styled,
    diagram_kind: art?.kind,
    title,
    source: srcPath,
  };
  writeSlotMeta(rootDir, slot);
  // Mermaid renders directly as Unicode box art via the slot marker (single marker row expands to full diagram).
  const md = formatMarkers(slotId, title);
  return {
    slot,
    markdown: md,
    summary: art
      ? `Prepared native Mermaid diagram slot #${slotId} '${title}' (${textLines.length} lines of Unicode box art).`
      : `Prepared Mermaid slot #${slotId} '${title}' (diagram type not supported for Unicode art; showing source).`,
  };
}

/**
 * No name resolves, and everything else goes to a proxy that is not there, this machine included.
 * WebRTC would go around the proxy.
 */
const NO_NETWORK_ARGS = [
  "--host-resolver-rules=MAP * ~NOTFOUND",
  "--proxy-server=http://127.0.0.1:9",
  "--proxy-bypass-list=<-loopback>",
  "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
];

async function prepareHtml(rootDir: string, input: ShowMediaInput): Promise<ShowMediaResult> {
  const htmlDir = NodePath.join(rootDir, "html");
  ensureDir(htmlDir);
  let htmlPath: string;
  if (input.path) {
    htmlPath = resolveUserPath(input.path, input.cwd);
    if (!NodeFS.existsSync(htmlPath)) throw new Error(`HTML file not found: ${htmlPath}`);
  } else if (input.content && input.content.trim()) {
    htmlPath = NodePath.join(htmlDir, `${hashKey([input.content])}.html`);
    NodeFS.writeFileSync(htmlPath, input.content, { encoding: "utf8", mode: 0o600 });
    NodeFS.chmodSync(htmlPath, 0o600);
  } else {
    throw new Error("show_media(html) requires 'path' or 'content'.");
  }

  const snapPath = NodePath.join(htmlDir, `${hashKey([fileFingerprint(htmlPath), input.network ? "network" : "offline"])}.png`);
  const ok = await renderCachedFile(snapPath, async (tmpSnap) => {
    const browsers = [
      "chromium", "google-chrome", "google-chrome-stable", "chromium-browser",
      ...(process.platform === "darwin"
        ? [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
          ]
        : []),
    ];
    let captured = false;
    let lastErr: unknown = null;
    for (const bin of browsers) {
      const profileDir = NodeFS.mkdtempSync(NodePath.join(htmlDir, "chrome-profile-"));
      NodeFS.chmodSync(profileDir, 0o700);
      try {
        await execFileAsync(
          bin,
          [
            "--headless=new",
            "--disable-gpu",
            `--user-data-dir=${profileDir}`,
            "--disable-extensions",
            "--no-first-run",
            "--disable-background-networking",
            "--disable-component-update",
            "--window-size=960,540",
            ...(input.network ? [] : NO_NETWORK_ARGS),
            `--screenshot=${tmpSnap}`,
            pathToFileURL(htmlPath).href,
          ],
          { timeout: 20_000 },
        );
        if (NodeFS.existsSync(tmpSnap) && NodeFS.statSync(tmpSnap).size > 0) {
          captured = true;
          break;
        }
      } catch (err) {
        // That another browser is not installed says less than why this one failed.
        if ((err as NodeJS.ErrnoException).code !== "ENOENT" || lastErr === null) lastErr = err;
      } finally {
        try {
          NodeFS.rmSync(profileDir, { recursive: true, force: true });
        } catch {}
      }
    }
    if (!captured) {
      throw new Error(`Failed to snapshot HTML with headless Chromium: ${lastErr instanceof Error ? lastErr.message : String(lastErr)}`);
    }
    if (NodeFS.statSync(tmpSnap).size > readMediaBudgetConfig().maxImageBytes) {
      const compactSnap = scratchSiblingPath(snapPath);
      try {
        if (await compactPngToByteBudget(tmpSnap, compactSnap)) {
          NodeFS.renameSync(compactSnap, tmpSnap);
        }
      } finally {
        try {
          NodeFS.rmSync(compactSnap, { force: true });
        } catch {}
      }
    }
  });
  if (!ok) {
    throw new Error(`Failed to render HTML snapshot for '${htmlPath}'.`);
  }

  const info = await probeMediaDimensions(snapPath);
  const { cols, rows } = fitCells(info.width || 960, info.height || 540, input.size ?? "large");
  const slotId = allocateSlotId(rootDir);
  const title = input.title?.trim() || NodePath.basename(htmlPath);
  const slot: NativeMediaSlotMeta = {
    slot_id: slotId,
    kind: "image",
    cols,
    rows,
    png: snapPath,
    title,
    source: htmlPath,
    orig_width: info.width || 960,
    orig_height: info.height || 540,
  };
  writeSlotMeta(rootDir, slot);
  return {
    slot,
    markdown: formatMarkers(slotId, title),
    summary: `Prepared native HTML snapshot slot #${slotId} '${title}' (${info.width || 960}x${info.height || 540}).${
      input.network ? "" : " The page had no network, so styles, scripts and images must be in it or next to it."
    }`,
  };
}

export async function prepareNativeMedia(
  input: ShowMediaInput,
  rootDir = nativeMediaRootDir(),
): Promise<ShowMediaResult> {
  // It is in /tmp, where someone else may have made it first to read and change what we show.
  ensurePrivateDir(rootDir);
  maybePruneNativeMediaTempDir(rootDir);
  const kind = inferMediaKind(input);
  switch (kind) {
    case "image":
      return prepareImage(rootDir, input);
    case "compare":
      return prepareCompare(rootDir, input);
    case "video":
      return prepareVideo(rootDir, input);
    case "audio":
      return prepareAudio(rootDir, input);
    case "pdf":
      return preparePdf(rootDir, input);
    case "mermaid":
      return prepareMermaid(rootDir, input);
    case "html":
      return prepareHtml(rootDir, input);
  }
}
