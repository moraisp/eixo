// Makes the images, audio and video that a model gets as small as they can be without the model
// losing anything it could use.
//
// agy sends every file of a conversation again with each request, at about 0.3 MB a second, so a
// megabyte costs about four seconds each time (docs/performance.md). Claude Code keeps
// images below about 500 KB itself. Codex does not, but large ones hardly slow it down.
//
// What comes out is WebP, Ogg Opus and MP4 (H.264, AAC). WebP is read by Gemini, Claude, OpenAI, Grok
// and DeepSeek; only Gemini takes audio and video files, and it takes these.
//
// Whatever goes wrong here, the model gets the original.
import { execFile } from "node:child_process";
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { promisify } from "node:util";

import { isSafeMagickPath, probeMediaDimensions, renderCachedFile } from "./mediaEngine.ts";
import { ensurePrivateDir } from "./tuiProviderHost.ts";

const execFileAsync = promisify(execFile);

/** A file up to this size costs about half a second per request, and stays as it is. */
const SMALL_BYTES = 150_000;
/** A copy has to be this much smaller, or a second round of compression is not worth it. */
const WORTHWHILE = 0.8;
const ENCODE_TIMEOUT_MS = 60_000;

/**
 * The most pixels of an image a model can use. Claude has the largest documented limit: 4,784 patches
 * of 28×28 and 2,576 on the long edge. Gemini gives an image 1,120 tokens at "high", and half and a
 * quarter of that below. It does not document pixels; at 48×48 for a token, "high" is 2.6 million.
 */
const IMAGE_PIXELS = { high: 3_750_000, medium: 1_875_000, low: 940_000 } as const;
const IMAGE_EDGE = 2576;
/** Gemini gives a frame 70 tokens, and 280 at "high": about 0.16 and 0.65 million pixels, with room. */
const VIDEO_PIXELS = { high: 1280 * 720, medium: 640 * 360, low: 640 * 360 } as const;
/**
 * The frames a second that stay, or as many as agy asks for. It may ask for none, and then newer models
 * pick the moments themselves: Gemini Helium saw a word that was there for 0.4 s, between two seconds.
 */
const VIDEO_FPS = { high: 20, medium: 10, low: 10 } as const;
/** Gemini turns audio into one channel at 16 kbit/s. */
const AUDIO_ARGS = ["-ac", "1", "-ar", "24000", "-c:a", "libopus", "-b:a", "16k"];

const IMAGES = new Set([".png", ".jpg", ".jpeg", ".webp", ".heic", ".heif"]);
const IMAGE_MIME_EXTENSIONS: Readonly<Record<string, string>> = {
  "image/png": ".png",
  "image/jpeg": ".jpg",
  "image/jpg": ".jpg",
  "image/webp": ".webp",
  "image/heic": ".heic",
  "image/heif": ".heif",
};
const AUDIO = new Set([".mp3", ".wav", ".m4a", ".aac", ".ogg", ".opus", ".flac"]);
const VIDEO = new Set([".mp4", ".webm"]);
const SAFE_ATTACHMENT_ID = /^[A-Za-z0-9_-]+$/;

/** True when `path` has an image, audio, or video extension that `leanRead` handles. */
export function isLeanMediaPath(path: string): boolean {
  const extension = NodePath.extname(path).toLowerCase();
  return IMAGES.has(extension) || AUDIO.has(extension) || VIDEO.has(extension);
}

type Detail = keyof typeof IMAGE_PIXELS;
type Args = Readonly<Record<string, unknown>>;

const record = (value: unknown): Args => (value && typeof value === "object" && !Array.isArray(value) ? (value as Args) : {});
const detailOf = (value: unknown, otherwise: Detail): Detail =>
  value === "high" || value === "medium" || value === "low" ? value : otherwise;
const numberOf = (value: unknown): number | null => (typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null);

interface Section {
  readonly startMs: number;
  readonly endMs: number;
}

/** The part of a file that agy's `read_file` is about to show, by the rules in its description. */
export function sectionOf(options: Args, durationMs: number, defaultMs: number, maxMs: number): Section {
  const start = numberOf(options.StartTime);
  const end = numberOf(options.EndTime);
  const from = start ?? (end === null ? 0 : Math.max(0, end - defaultMs));
  const to = end === null ? from + defaultMs : Math.min(end, from + maxMs);
  return { startMs: Math.min(from, durationMs), endMs: Math.min(to, durationMs) };
}

/** `song from 15s to 50s of 135s`: the clip starts at 0 again, so its name says where it is from. */
function clipName(stem: string, section: Section, durationMs: number): string {
  const seconds = (ms: number) => `${Number((ms / 1000).toFixed(1))}s`;
  return `${stem} from ${seconds(section.startMs)} to ${seconds(section.endMs)} of ${seconds(durationMs)}`;
}

/** Fills `target` once, and says whether what is there is worth using in place of `originalBytes`. */
async function encode(target: string, originalBytes: number, render: (path: string) => Promise<unknown>): Promise<boolean> {
  ensurePrivateDir(NodePath.dirname(target));
  const done = await renderCachedFile(target, async (path) => void (await render(path)));
  return done && NodeFS.statSync(target).size < originalBytes * WORTHWHILE;
}

const run = (program: string, args: ReadonlyArray<string>) =>
  execFileAsync(program, [...args], { timeout: ENCODE_TIMEOUT_MS, maxBuffer: 1024 * 1024 });

const ffmpeg = (args: ReadonlyArray<string>) =>
  run("ffmpeg", ["-nostdin", "-v", "error", "-y", "-protocol_whitelist", "file,pipe", ...args]);

/** Before `-i`, so that ffmpeg goes straight to the section. */
const cut = (section: Section | null) =>
  section ? ["-ss", String(section.startMs / 1000), "-t", String((section.endMs - section.startMs) / 1000)] : [];

/** A copy without any loss if that is small, as for drawings and screens, and one at 95% otherwise. */
async function leanImage(path: string, bytes: number, detail: Detail, target: string): Promise<string | null> {
  if (!isSafeMagickPath(path) || !isSafeMagickPath(target)) return null;
  const webp = (out: string, options: ReadonlyArray<string>) =>
    run("magick", [
      `${path}[0]`, "-auto-orient", "-strip",
      "-resize", `${IMAGE_PIXELS[detail]}@>`, "-resize", `${IMAGE_EDGE}x${IMAGE_EDGE}>`,
      ...options, `WEBP:${out}`,
    ]);
  // A JPEG has its losses already, and keeping them exactly takes more room than the JPEG.
  const isPhoto = /\.jpe?g$/iu.test(path);
  const done = await encode(target, bytes, async (out) => {
    const exact = `${out}.exact`;
    try {
      const [isExact] = await Promise.all([
        isPhoto ? false : webp(exact, ["-define", "webp:lossless=true", "-quality", "75"]).then(() => true, () => false),
        webp(out, ["-quality", "95", "-define", "webp:use-sharp-yuv=true", "-define", "webp:alpha-quality=100"]),
      ]);
      const size = (file: string) => NodeFS.statSync(file).size;
      if (isExact && size(exact) <= Math.max(SMALL_BYTES, size(out))) NodeFS.renameSync(exact, out);
    } finally {
      NodeFS.rmSync(exact, { force: true });
    }
  });
  return done ? target : null;
}

const leanAudio = async (path: string, bytes: number, section: Section | null, target: string): Promise<string | null> =>
  (await encode(target, bytes, (out) =>
    ffmpeg([...cut(section), "-i", path, "-map", "0:a:0", "-map_metadata", "-1", ...AUDIO_ARGS, "-f", "ogg", out]),
  ))
    ? target
    : null;

const leanVideo = async (
  path: string, bytes: number, section: Section | null, detail: Detail, fps: number, target: string,
): Promise<string | null> => {
  // Even sizes, as H.264 needs them, and never larger than the original.
  const scale = `min(1\\,sqrt(${VIDEO_PIXELS[detail]}/(iw*ih)))`;
  // Rounding up takes the frame at each step. By default ffmpeg takes one half a step later.
  const filter = `fps=${fps}:round=up,scale=w='trunc(iw*${scale}/2)*2':h='trunc(ih*${scale}/2)*2':flags=lanczos`;
  const done = await encode(target, bytes, (out) =>
    ffmpeg([
      ...cut(section), "-i", path, "-map", "0:v:0", "-map", "0:a:0?", "-map_metadata", "-1", "-vf", filter,
      "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p",
      "-c:a", "aac", "-ac", "1", "-ar", "24000", "-b:a", "32k", "-movflags", "+faststart", "-f", "mp4", out,
    ]),
  );
  return done ? target : null;
};

/**
 * What to change in a call of agy's `read_file` so that it reads a lean copy, made in `directory`.
 * Null leaves the call alone. If only a section is asked for, the copy has only that.
 */
export async function leanRead(args: Args, directory: string): Promise<Record<string, unknown> | null> {
  try {
    const path = typeof args.Path === "string" ? args.Path : "";
    const extension = NodePath.extname(path).toLowerCase();
    const isVideo = VIDEO.has(extension);
    if (!NodePath.isAbsolute(path) || !(isVideo || IMAGES.has(extension) || AUDIO.has(extension))) return null;
    const stat = NodeFS.statSync(path);
    const rel = NodePath.relative(directory, path);
    const insideDirectory = rel === "" || (rel !== ".." && !rel.startsWith(`..${NodePath.sep}`) && !NodePath.isAbsolute(rel));
    if (!stat.isFile() || stat.size <= SMALL_BYTES || insideDirectory) return null;
    const stem = NodePath.basename(path, NodePath.extname(path));
    /** Each version of the original, and each way it was asked for, has a folder, so names stay readable. */
    const copy = (asked: ReadonlyArray<unknown>, name: string) => {
      const key = JSON.stringify([path, stat.mtimeMs, stat.size, ...asked]);
      return NodePath.join(directory, NodeCrypto.createHash("sha256").update(key).digest("hex").slice(0, 8), name);
    };

    if (IMAGES.has(extension)) {
      const detail = detailOf(record(args.ImageOptions).MediaResolution, "high");
      const lean = await leanImage(path, stat.size, detail, copy([detail], `${stem}.webp`));
      return lean === null ? null : { Path: lean };
    }

    const media = await probeMediaDimensions(path);
    const durationMs = Math.round(media.duration * 1000);
    if (durationMs <= 0) return null;
    const key = isVideo ? "VideoOptions" : "AudioOptions";
    const options = record(args[key]);
    const fps = Math.min(24, numberOf(options.FPS) || 1);
    const rawSection = isVideo
      ? sectionOf(options, durationMs, 60_000 / fps, 600_000 / fps)
      : sectionOf(options, durationMs, 300_000, 1_800_000);
    const section: Section = {
      startMs: Math.round(rawSection.startMs),
      endMs: Math.round(rawSection.endMs),
    };
    if (section.endMs <= section.startMs) return null;
    const isPart = section.startMs > 0 || section.endMs < durationMs;
    const part = isPart ? section : null;
    const name = isPart ? clipName(stem, section, durationMs) : stem;

    let lean: string | null;
    if (isVideo) {
      const detail = detailOf(options.MediaResolution, "low");
      const rate = Number(Math.min(media.fps || 24, Math.max(VIDEO_FPS[detail], fps)).toFixed(3));
      lean = await leanVideo(path, stat.size, part, detail, rate, copy([part, VIDEO_PIXELS[detail], rate], `${name}.mp4`));
    } else {
      lean = await leanAudio(path, stat.size, part, copy([part], `${name}.ogg`));
    }
    if (!lean) return null;
    return isPart
      ? { Path: lean, [key]: { ...options, StartTime: 0, EndTime: section.endMs - section.startMs } }
      : { Path: lean };
  } catch {
    return null;
  }
}

interface Attachment {
  readonly type: string;
  readonly id: string;
  readonly name: string;
  readonly mimeType: string;
  readonly sizeBytes: number;
}

/** The user's attachments with lean copies in place of large images and audio, next to the originals. */
export async function leanAttachments<A extends Attachment>(attachments: ReadonlyArray<A>, directory: string): Promise<ReadonlyArray<A>> {
  return Promise.all(
    attachments.map(async (attachment) => {
      if (!SAFE_ATTACHMENT_ID.test(attachment.id)) return attachment;
      const nameExtension = NodePath.extname(attachment.name).toLowerCase();
      const mimeExtension = IMAGE_MIME_EXTENSIONS[attachment.mimeType.toLowerCase()];
      const isImage = attachment.type === "image" && (Boolean(mimeExtension) || IMAGES.has(nameExtension));
      const isAudio = attachment.type === "file" && AUDIO.has(nameExtension) && attachment.mimeType.startsWith("audio/");
      if (!(isImage || isAudio) || attachment.sizeBytes <= SMALL_BYTES) return attachment;
      try {
        const candidates = isImage
          ? [...new Set([mimeExtension, nameExtension].filter((ext): ext is string => typeof ext === "string" && IMAGES.has(ext)))]
          : [nameExtension];
        let original: string | null = null;
        let size = 0;
        for (const ext of candidates) {
          const candidate = NodePath.join(directory, `${attachment.id}${ext}`);
          try {
            const st = NodeFS.statSync(candidate);
            if (st.isFile()) {
              original = candidate;
              size = st.size;
              break;
            }
          } catch {}
        }
        if (!original) return attachment;
        const base = NodePath.join(directory, `${attachment.id}-lean`);
        const lean = isImage
          ? await leanImage(original, size, "high", `${base}.webp`)
          : await leanAudio(original, size, null, `${base}.ogg`);
        if (!lean) return attachment;
        const leanExtension = NodePath.extname(lean);
        return {
          ...attachment,
          id: NodePath.basename(lean, leanExtension),
          name: `${NodePath.basename(attachment.name, NodePath.extname(attachment.name))}${leanExtension}`,
          mimeType: isImage ? "image/webp" : "audio/ogg",
          sizeBytes: NodeFS.statSync(lean).size,
        };
      } catch {
        return attachment;
      }
    }),
  );
}
