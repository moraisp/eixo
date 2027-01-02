import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import { leanAttachments, leanRead, sectionOf } from "../src/agentMedia.ts";
import { hookOutput } from "../src/permissionHook.ts";

const has = (program: string) => {
  try {
    execFileSync("which", [program], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
};
const noMagick = has("magick") ? false : "needs magick";
const noFfmpeg = has("ffmpeg") && has("ffprobe") ? false : "needs ffmpeg";

function folder(t: { after(fn: () => void): void }) {
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-lean-"));
  t.after(() => NodeFS.rmSync(root, { recursive: true, force: true }));
  return { root, copies: NodePath.join(root, "copies"), at: (name: string) => NodePath.join(root, name) };
}
const magick = (...args: Array<string>) => execFileSync("magick", args).toString();
const ffmpeg = (...args: Array<string>) => execFileSync("ffmpeg", ["-nostdin", "-v", "error", "-y", ...args]);
const probe = (path: string, entries: string) =>
  execFileSync("ffprobe", ["-v", "error", "-show_entries", entries, "-of", "csv=p=0", path]).toString().trim();
const size = (path: unknown) => NodeFS.statSync(String(path)).size;

test("sectionOf follows the windows that agy's read_file describes", () => {
  const of = (options: object, duration = 1_000_000) => Object.values(sectionOf(options as any, duration, 300_000, 1_800_000));
  assert.deepEqual(of({}), [0, 300_000]);
  assert.deepEqual(of({}, 30_000), [0, 30_000]);
  assert.deepEqual(of({ StartTime: 15_000, EndTime: 50_000 }), [15_000, 50_000]);
  assert.deepEqual(of({ StartTime: 900_000 }), [900_000, 1_000_000]);
  assert.deepEqual(of({ EndTime: 400_000 }), [100_000, 400_000]);
  assert.deepEqual(of({ StartTime: 0, EndTime: 9_000_000 }, 9_000_000), [0, 1_800_000]);
});

test("a large photo becomes a WebP that keeps its pixels, and is made once", { skip: noMagick }, async (t) => {
  const { at, copies } = folder(t);
  magick("-size", "1200x900", "-seed", "7", "plasma:red-blue", "-attenuate", "0.4", "+noise", "Gaussian", at("photo.png"));
  const change = await leanRead({ Path: at("photo.png") }, copies);
  assert.ok(change && String(change.Path).endsWith("photo.webp"));
  assert.ok(size(change.Path) < size(at("photo.png")) * 0.8);
  assert.equal(magick("identify", "-format", "%m %wx%h", String(change.Path)), "WEBP 1200x900");
  const made = NodeFS.statSync(String(change.Path)).ino;
  assert.deepEqual(await leanRead({ Path: at("photo.png") }, copies), change);
  assert.equal(NodeFS.statSync(String(change.Path)).ino, made);
  // A copy is never copied again.
  assert.equal(await leanRead({ Path: change.Path }, NodePath.dirname(NodePath.dirname(String(change.Path)))), null);
});

test("a drawing stays exact, with what is see-through", { skip: noMagick }, async (t) => {
  const { at, copies } = folder(t);
  magick("-size", "900x900", "xc:none", "-fill", "#d03060", "-draw", "circle 450,450 450,90", "-define", "png:compression-level=0", at("drawing.png"));
  const change = await leanRead({ Path: at("drawing.png") }, copies);
  assert.deepEqual(NodeFS.readdirSync(NodePath.dirname(String(change?.Path))), ["drawing.webp"]);
  assert.equal(magick(String(change?.Path), "-format", "%[pixel:p{450,450}] %[fx:p{2,2}.a]", "info:"), "srgba(208,48,96,1) 0");
});

test("an image is no larger than a model can use, and smaller if less detail is asked for", { skip: noMagick }, async (t) => {
  const { at, copies } = folder(t);
  magick("-size", "4000x3000", "gradient:red-blue", "-attenuate", "0.2", "+noise", "Gaussian", at("huge.jpg"));
  magick("-size", "5000x400", "gradient:red-blue", "-attenuate", "0.2", "+noise", "Gaussian", at("strip.png"));
  const pixels = async (args: object) =>
    magick("identify", "-format", "%w %h", String((await leanRead(args as any, copies))?.Path)).split(" ").map(Number);
  const [width, height] = await pixels({ Path: at("huge.jpg") });
  assert.ok(width! * height! <= 3_760_000 && width! * height! > 3_600_000, `${width}x${height}`);
  assert.equal((await pixels({ Path: at("strip.png") }))[0], 2576);
  const [w, h] = await pixels({ Path: at("huge.jpg"), ImageOptions: { MediaResolution: "low" } });
  assert.ok(w! * h! <= 950_000, `${w}x${h}`);
});

test("audio is cut to the section that is asked for, and its name says where it is from", { skip: noFfmpeg }, async (t) => {
  const { at, copies } = folder(t);
  ffmpeg("-f", "lavfi", "-i", "sine=440:duration=20", "-f", "lavfi", "-i", "sine=880:duration=20", "-filter_complex", "amerge", "-ar", "48000", at("song.wav"));
  const whole = await leanRead({ Path: at("song.wav") }, copies);
  assert.deepEqual(Object.keys(whole ?? {}), ["Path"]);
  assert.equal(probe(String(whole?.Path), "stream=codec_name,channels"), "opus,1");
  assert.ok(size(whole?.Path) < 20 * 3_000, `${size(whole?.Path)} bytes for 20 s`);
  const part = await leanRead({ Path: at("song.wav"), AudioOptions: { StartTime: 5_000, EndTime: 12_500 } }, copies);
  assert.equal(NodePath.basename(String(part?.Path)), "song from 5s to 12.5s of 20s.ogg");
  assert.deepEqual(part?.AudioOptions, { StartTime: 0, EndTime: 7_500 });
  assert.ok(Math.abs(Number(probe(String(part?.Path), "format=duration")) - 7.5) < 0.1);
});

test("a video keeps the detail and the moments that a model may look at", { skip: noFfmpeg }, async (t) => {
  const { at, copies } = folder(t);
  ffmpeg("-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30:duration=6", "-f", "lavfi", "-i", "sine=440:duration=6", "-c:v", "libx264", "-preset", "ultrafast", "-crf", "12", "-c:a", "aac", at("clip.mp4"));
  const look = async (VideoOptions?: object) => {
    const change = await leanRead({ Path: at("clip.mp4"), ...(VideoOptions ? { VideoOptions } : {}) }, copies);
    return { change, stream: probe(String(change?.Path), "stream=codec_name,width,height,r_frame_rate").split("\n") };
  };
  const whole = await look();
  assert.deepEqual(whole.stream, ["h264,640,360,10/1", "aac,0/0"]);
  assert.deepEqual(Object.keys(whole.change ?? {}), ["Path"]);
  const close = await look({ StartTime: 1_000, EndTime: 3_000, FPS: 5, MediaResolution: "high" });
  assert.equal(close.stream[0], "h264,1280,720,20/1");
  assert.equal((await look({ FPS: 24 })).stream[0], "h264,640,360,24/1");
  assert.deepEqual(close.change?.VideoOptions, { StartTime: 0, EndTime: 2_000, FPS: 5, MediaResolution: "high" });

  // The brightness of each frame is its number, at 30 a second.
  ffmpeg("-f", "lavfi", "-i", "color=black:s=640x360:r=30:d=8,format=gray,geq=lum='N',noise=alls=2:allf=t", "-c:v", "libx264", "-preset", "ultrafast", "-crf", "1", at("count.mp4"));
  const count = await leanRead({ Path: at("count.mp4"), VideoOptions: { StartTime: 3_000, EndTime: 7_000 } }, copies);
  const frames = execFileSync("ffmpeg", ["-v", "error", "-i", String(count?.Path), "-vf", "scale=1:1,format=gray", "-f", "rawvideo", "-"]);
  assert.equal(frames.length, 40);
  // Video keeps brightness from 16 to 235, and what comes out here goes from 0 to 255.
  const shadeOf = (number: number) => ((number - 16) * 255) / 219;
  frames.forEach((shade, i) => assert.ok(Math.abs(shade - shadeOf(90 + 3 * i)) <= 4, `frame ${i}: ${shade}`));
});

test("small, broken, missing and other files stay as they are", async (t) => {
  const { at, copies } = folder(t);
  NodeFS.writeFileSync(at("small.png"), Buffer.alloc(1_000));
  for (const name of ["broken.png", "broken.mp3", "broken.mp4", "notes.txt", "-odd[0].png"]) NodeFS.writeFileSync(at(name), Buffer.alloc(400_000, 7));
  for (const name of ["small.png", "broken.png", "broken.mp3", "broken.mp4", "notes.txt", "-odd[0].png", "missing.png"]) {
    assert.equal(await leanRead({ Path: at(name) }, copies), null, name);
  }
  assert.equal(await leanRead({ Path: "relative.png" }, copies), null);
  assert.equal(await leanRead({}, copies), null);
});

test("attachments get copies next to the originals, resolve jpeg->jpg, and reject traversal ids", { skip: noMagick }, async (t) => {
  const { root, at } = folder(t);
  magick("-size", "1200x900", "-seed", "7", "plasma:red-blue", "-attenuate", "0.4", "+noise", "Gaussian", at("att-1-1.png"));
  magick("-size", "2000x1500", "-seed", "9", "plasma:green-yellow", "-attenuate", "0.4", "+noise", "Gaussian", "-quality", "100", at("att-1-3.jpg"));
  const image = { type: "image", id: "att-1-1", name: "shot.png", mimeType: "image/png", sizeBytes: size(at("att-1-1.png")) };
  const jpeg = { type: "image", id: "att-1-3", name: "camera.jpeg", mimeType: "image/jpeg", sizeBytes: size(at("att-1-3.jpg")) };
  const text = { type: "file", id: "att-1-2", name: "log.txt", mimeType: "text/plain", sizeBytes: 900_000 };
  const traversal = { type: "image", id: "../att-1-1", name: "evil.png", mimeType: "image/png", sizeBytes: size(at("att-1-1.png")) };
  const subDir = NodePath.join(root, "sub");
  NodeFS.mkdirSync(subDir, { recursive: true });
  const [lean, leanJpeg, same] = await leanAttachments([image, jpeg, text], root);
  assert.equal(same, text);
  assert.deepEqual([lean?.id, lean?.name, lean?.mimeType], ["att-1-1-lean", "shot.webp", "image/webp"]);
  assert.equal(size(at("att-1-1-lean.webp")), lean?.sizeBytes);
  assert.deepEqual([leanJpeg?.id, leanJpeg?.name, leanJpeg?.mimeType], ["att-1-3-lean", "camera.webp", "image/webp"]);
  assert.equal(size(at("att-1-3-lean.webp")), leanJpeg?.sizeBytes);
  assert.deepEqual(await leanAttachments([traversal], subDir), [traversal]);
  const gone = { ...image, id: "att-9-9" };
  assert.deepEqual(await leanAttachments([gone], root), [gone]);
});

test("video read_file overwrite emits integer EndTime for non-divisor FPS", { skip: noFfmpeg }, async (t) => {
  const { at, copies } = folder(t);
  ffmpeg("-f", "lavfi", "-i", "testsrc2=s=1280x720:r=10:d=12", "-c:v", "libx264", "-preset", "veryfast", at("clip.mp4"));
  const change = await leanRead({ Path: at("clip.mp4"), VideoOptions: { FPS: 7 } }, copies);
  assert.ok(change?.VideoOptions && typeof change.VideoOptions === "object");
  const vo = change.VideoOptions as { StartTime?: number; EndTime?: number };
  assert.equal(Number.isInteger(vo.StartTime), true);
  assert.equal(Number.isInteger(vo.EndTime), true);
});

test("agy hears of changed arguments without an approval, and Cursor never does", () => {
  const answer = { verdict: "allow", overwrite: { Path: "/x.webp" } } as const;
  assert.deepEqual(hookOutput("antigravity", answer), { overwrite: { Path: "/x.webp" } });
  assert.deepEqual(hookOutput("cursor", answer), { permission: "allow" });
});
