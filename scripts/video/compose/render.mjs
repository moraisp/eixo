// Turns the recording into a video: a browser without a window draws each frame, ffmpeg puts them together.
//
//   node compose/render.mjs [--out file.mp4] [--fps 30] [--from s] [--to s] [--stills 1.5,12,40]
//
// `--stills` writes single frames as PNG files instead of a video.
import { spawn } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { parseArgs } from "node:util";

import { FOLDER as VOICE } from "../voice/voice.mjs";
import { OUT, serve } from "./serve.mjs";

const { values: options } = parseArgs({
  options: {
    out: { type: "string", default: NodePath.join(OUT, "eixo.mp4") },
    fps: { type: "string", default: "30" },
    from: { type: "string", default: "0" },
    to: { type: "string" },
    stills: { type: "string" },
    browser: { type: "string", default: process.env.CHROME ?? "chromium" },
  },
});
const FPS = Number(options.fps);
const SIZE = { width: 1920, height: 1080 };

/** A browser that is told what to do over its debugging connection. */
async function browser() {
  const profile = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-video-browser-"));
  const child = spawn(
    options.browser,
    [
      "--headless=new",
      "--remote-debugging-port=0",
      `--user-data-dir=${profile}`,
      `--window-size=${SIZE.width},${SIZE.height}`,
      "--force-device-scale-factor=1",
      "--hide-scrollbars",
      "--no-first-run",
      "--disable-extensions",
      "--font-render-hinting=none",
      "about:blank",
    ],
    { stdio: ["ignore", "ignore", "pipe"] },
  );
  const address = await new Promise((resolve, reject) => {
    let said = "";
    child.stderr.on("data", (data) => {
      said += data;
      const found = /DevTools listening on (ws:\/\/\S+)/u.exec(said);
      if (found) resolve(found[1]);
    });
    child.on("exit", (code) => reject(new Error(`${options.browser} ended (${code})\n${said}`)));
  });
  const socket = new WebSocket(address);
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve, { once: true });
    socket.addEventListener("error", reject, { once: true });
  });
  let last = 0;
  const waiting = new Map();
  const errors = [];
  socket.addEventListener("message", (message) => {
    const reply = JSON.parse(message.data);
    // What goes wrong in the page before it can say so itself, such as a script that does not parse.
    if (reply.method === "Runtime.exceptionThrown") {
      const details = reply.params.exceptionDetails;
      errors.push(`${details.exception?.description ?? details.text} (${details.url ?? ""}:${details.lineNumber + 1})`);
    }
    const call = waiting.get(reply.id);
    if (!call) return;
    waiting.delete(reply.id);
    if (reply.error) call.reject(new Error(`${call.method}: ${reply.error.message}`));
    else call.resolve(reply.result);
  });
  const send = (method, params = {}, sessionId) =>
    new Promise((resolve, reject) => {
      const id = (last += 1);
      waiting.set(id, { resolve, reject, method });
      socket.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
    });
  return {
    send,
    errors,
    close() {
      socket.close();
      child.kill();
      NodeFS.rmSync(profile, { recursive: true, force: true });
    },
  };
}

const { server, url } = await serve();
const chrome = await browser();
try {
  const { targetId } = await chrome.send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await chrome.send("Target.attachToTarget", { targetId, flatten: true });
  const page = (method, params) => chrome.send(method, params, sessionId);
  const evaluate = async (expression) => {
    const { result, exceptionDetails } = await page("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  };
  await page("Emulation.setDeviceMetricsOverride", { ...SIZE, deviceScaleFactor: 1, mobile: false });
  await page("Page.enable");
  await page("Runtime.enable");
  await page("Page.navigate", { url });
  for (const patience = Date.now() + 60_000; ; ) {
    const state = await evaluate("window.failed ? 'failed: ' + window.failed : window.ready ? 'ready' : ''");
    if (state === "ready") break;
    if (state) throw new Error(state);
    if (chrome.errors.length > 0) throw new Error(`the page failed: ${chrome.errors.join("\n")}`);
    if (Date.now() > patience) throw new Error(`the page is not ready after a minute: still ${await evaluate("window.phase")}`);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  const duration = await evaluate("window.duration");
  const shot = async () => Buffer.from((await page("Page.captureScreenshot", { format: "png", optimizeForSpeed: true })).data, "base64");

  NodeFS.mkdirSync(OUT, { recursive: true });
  if (options.stills) {
    for (const time of options.stills.split(",").map(Number)) {
      await evaluate(`seek(${time})`);
      const file = NodePath.join(OUT, `still-${time.toFixed(1).padStart(5, "0")}.png`);
      NodeFS.writeFileSync(file, await shot());
      console.log(file);
    }
  } else {
    const from = Number(options.from);
    const to = Math.min(duration, Number(options.to ?? duration));
    const frames = Math.round((to - from) * FPS);
    // The spoken lines go under the frames, each where its caption comes up.
    const lines = JSON.parse(await evaluate("JSON.stringify(player.voices)"))
      .filter((line) => line.t >= from && line.t < to && NodeFS.existsSync(NodePath.join(VOICE, line.file)));
    const sound =
      lines.length === 0
        ? []
        : [
            ...lines.flatMap((line) => ["-i", NodePath.join(VOICE, line.file)]),
            "-filter_complex",
            `${lines.map((line, at) => `[${at + 1}:a]adelay=${Math.round((line.t - from) * 1000)}:all=1[a${at}]`).join(";")};` +
              `${lines.map((_, at) => `[a${at}]`).join("")}amix=inputs=${lines.length}:normalize=0,` +
              `loudnorm=I=-16:TP=-1.5:LRA=11,apad=whole_dur=${(to - from).toFixed(3)}[sound]`,
            "-map", "0:v", "-map", "[sound]", "-c:a", "aac", "-b:a", "160k", "-ar", "48000", "-ac", "2",
          ];
    const ffmpeg = spawn(
      "ffmpeg",
      ["-y", "-loglevel", "error", "-f", "image2pipe", "-framerate", String(FPS), "-c:v", "png", "-i", "-", ...sound,
        "-c:v", "libx264", "-preset", "slow", "-crf", "17", "-pix_fmt", "yuv420p", "-movflags", "+faststart", options.out],
      { stdio: ["pipe", "inherit", "inherit"] },
    );
    const encoded = new Promise((resolve, reject) => ffmpeg.on("exit", (code) => (code === 0 ? resolve() : reject(new Error(`ffmpeg ended (${code})`)))));
    let frame = null;
    const began = Date.now();
    for (let at = 0; at < frames; at++) {
      const changed = await evaluate(`seek(${from + at / FPS})`);
      if (changed || !frame) frame = await shot();
      if (!ffmpeg.stdin.write(frame)) await new Promise((resolve) => ffmpeg.stdin.once("drain", resolve));
      if (at % FPS === 0) process.stdout.write(`\r${(from + at / FPS).toFixed(0)} of ${to.toFixed(0)} s`);
    }
    ffmpeg.stdin.end();
    await encoded;
    const said = lines.length > 0 ? `${lines.length} spoken lines` : "no sound";
    console.log(`\r${options.out}: ${(to - from).toFixed(1)} s, ${frames} frames, ${said}, in ${((Date.now() - began) / 1000).toFixed(0)} s`);
  }
} finally {
  chrome.close();
  server.close();
}
