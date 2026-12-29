// What each harness of the video says, and when. A turn is chosen by the words of its prompt. Nothing here
// thinks: the texts, commands and outputs are written down, and only the files are written for real.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import { CLOCK, CLOCK_TEST, FILES, PAPER, TIDES_PLUGIN, quickFix, realFix, restyled, testLog } from "./project.mjs";

export interface Step {
  readonly text: string;
  readonly status: "pending" | "running" | "completed";
}

export interface Subagent {
  sleep(ms: number): Promise<void>;
  run(command: string, output?: string, options?: { ms?: number }): Promise<void>;
  say(text: string): Promise<void>;
}

/** What a harness can do in a turn. Each call shows in eixo as it would for a real harness. */
export interface Turn {
  readonly prompt: string;
  readonly cwd: string;
  sleep(ms: number): Promise<void>;
  /** Waits until the storyboard says so with `stage.signal(name)`. */
  gate(name: string): Promise<void>;
  /** Waits until the user says something into the running turn, and returns it. */
  steered(): Promise<string>;
  /** Text of the answer, word by word. */
  say(text: string, options?: { wps?: number }): Promise<void>;
  think(text: string, options?: { wps?: number }): Promise<void>;
  /** A command and what it printed. It is not run. */
  run(command: string, output?: string, options?: { exitCode?: number; ms?: number }): Promise<void>;
  /** A tool that the harness used, as a row. It is not called. */
  used(toolName: string, input: Record<string, unknown>, output?: string, options?: { ms?: number }): Promise<void>;
  /** Writes a file for real, so that a rollback has something to restore. `at` is where, if not in the project. */
  write(file: string, content: string | ((before: string) => string), options?: { ms?: number; at?: string }): Promise<void>;
  /** Puts a file that the recording prepared into the project: the chart, the clip. */
  place(file: string, source: string, options?: { ms?: number }): Promise<void>;
  /** The harness's own todo list: always all of it. */
  todos(steps: ReadonlyArray<Step>): Promise<void>;
  /** Asks for a command. True if it was allowed. */
  ask(command: string, reason: string): Promise<boolean>;
  /** How full the context is. */
  usage(usedTokens: number, options?: { threshold?: number; output?: number }): Promise<void>;
  /** The harness compacts by itself. */
  compact(before: number, after: number, options?: { ms?: number }): Promise<void>;
  /** A subagent of the harness's own. */
  subagent(title: string, prompt: string, work: (agent: Subagent) => Promise<string>): Promise<void>;
  /** Calls a tool of eixo for real: `show_media`, `run_with_secret`, `delegate`. Returns what it answered. */
  tool(name: string, args: Record<string, unknown>, options?: { show?: boolean }): Promise<string>;
}

export interface Harness {
  readonly kind: string;
  readonly name: string;
  readonly title: string;
  readonly models: ReadonlyArray<{ readonly slug: string; readonly name: string }>;
  readonly contextWindow: number;
  readonly compactAt: number;
  /** Percent used of the session and of the week. */
  readonly quota: readonly [number, number];
  answer(turn: Turn): Promise<void>;
}

const CONFIG = process.env.EIXO_CONFIG_DIR ?? "";

/** The plan of the story. The video ends when its last step is done. */
const PLAN = ["Read the tide tables", "Write the clock and its tests", "Install ffmpeg", "Review and fix", "Chart and screen recording"];
/** The plan with some steps done, by their numbers from 1, and one that is worked on. */
const plan = (done: ReadonlyArray<number>, running = 0): ReadonlyArray<Step> =>
  PLAN.map((text, at) => ({ text, status: done.includes(at + 1) ? "completed" : at + 1 === running ? "running" : "pending" }));

/** The line that shows what `show_media` made. */
const media = (answer: string) => /⟦media:[^⟧]+⟧/u.exec(answer)?.[0] ?? "";

const said = (prompt: string, words: RegExp) => words.test(prompt);

// ── Claude: builds the clock ────────────────────────────────────────────────────────────────────────────────

async function claudeBuilds(t: Turn) {
  await t.usage(14_000);
  await t.think("The tables are in data/faro.csv. A clock needs the last high tide, and half a day on top.", { wps: 60 });
  await t.todos(plan([], 1));
  await t.run("cat data/faro.csv", FILES["data/faro.csv"], { ms: 450 });
  await t.run("cat tides/tables.py", FILES["tides/tables.py"], { ms: 350 });
  await t.usage(27_000);
  await t.todos(plan([1], 2));
  await t.say("The table has every high and low water. The clock takes the last high tide and adds half a day.", { wps: 34 });
  await t.write("tides/clock.py", CLOCK, { ms: 400 });
  await t.write("tests/test_clock.py", CLOCK_TEST, { ms: 400 });
  await t.usage(33_000);
  await t.gate("tests");
  if (!(await t.ask("python -m pytest -q", "Runs the new tests"))) return;
  await t.run("python -m pytest -q", testLog(3), { ms: 700 });
  await t.todos(plan([1, 2], 3));
  await t.say("All green. The screen recording needs `ffmpeg`, which is not installed here.", { wps: 34 });
  await t.gate("install");
  await t.tool("run_with_secret", {
    argv: ["pacman", "-S", "--noconfirm", "ffmpeg"],
    delivery: "sudo",
    reason: "Installs ffmpeg, which records the clock",
  });
  await t.todos(plan([1, 2, 3]));
  await t.usage(52_000);
  await t.say("`ffmpeg` is in. Before anything is drawn, I'll read the two months of the table for gaps.", { wps: 34 });
  // Reading a lot fills the context, up to where Claude compacts by itself.
  await t.gate("compact");
  await t.run("python -m tides.tables | head -n 120", FILES["data/faro.csv"].split("\n").slice(1, 121).join("\n"), { ms: 900 });
  await t.usage(109_000);
  await t.sleep(700);
  await t.run("python -m tides.tables | tail -n 120", FILES["data/faro.csv"].split("\n").slice(-121).join("\n"), { ms: 900 });
  await t.usage(148_000);
  await t.sleep(900);
  await t.usage(161_000);
  await t.sleep(600);
  await t.compact(161_000, 29_000, { ms: 1800 });
  await t.say("No gaps. The clock is ready for a review.", { wps: 30 });
}

async function claude(t: Turn) {
  if (said(t.prompt, /tide clock for Faro/iu)) return claudeBuilds(t);
  await t.say("Done.");
}

// ── Gemini Neon, on Antigravity: reviews, leads the team, shows the result and makes eixo the user's own ─────

async function neonReviews(t: Turn) {
  await t.usage(24_000);
  await t.todos(plan([1, 2, 3], 4));
  await t.run("cat tides/clock.py", CLOCK, { ms: 500 });
  await t.run("python -m tides.clock --at 18:00", "Next high tide: 28:14\n", { ms: 700 });
  await t.usage(27_000);
  await t.say(
    "**`28:14` is not a time.** `next_high` adds 12 to the hour of the last high tide and never goes past midnight. The tests only try mornings, so they pass.",
    { wps: 26 },
  );
}

async function neonQuickFix(t: Turn) {
  await t.write("tides/clock.py", quickFix, { ms: 500 });
  await t.run("python -m tides.clock --at 18:00", "Next high tide: 04:14\n", { ms: 600 });
  await t.usage(30_000);
  await t.say("It prints `04:14` now, but that is tomorrow, and nothing says so. This hides the bug.", { wps: 28 });
}

/** Whether a text has the reports of both executors. */
const bothDone = (text: string) => /chart done/u.test(text) && /record done/u.test(text);

async function neonShows(t: Turn) {
  await t.todos(plan([1, 2, 3, 5], 4));
  await t.say("Both are done. Here they are, as you asked.", { wps: 30 });
  await t.gate("show");
  const chart = await t.tool("show_media", { kind: "image", path: "out/tides.png", title: "High tide at Faro", size: "full" });
  await t.say(`Both high tides, from the table:\n\n${media(chart)}\n`, { wps: 30 });
  await t.usage(78_000);
  await t.gate("clip");
  const clip = await t.tool("show_media", { kind: "video", path: "out/clock.mp4", title: "The clock through the night", size: "full" });
  await t.say(`And the clock, running through the night:\n\n${media(clip)}\n`, { wps: 30 });
}

async function neonLeads(t: Turn) {
  await t.usage(36_000);
  await t.think("Two jobs with no file in common: one executor each.", { wps: 50 });
  const reports = await t.tool("delegate", {
    context: "The project is a tide clock for Faro. tides/clock.py reads data/faro.csv through tides/tables.py.",
    tasks: [
      { id: "chart", task: "Draw the chart: both high tides of today and tomorrow, as out/tides.png." },
      { id: "record", task: "Record the clock: a short clip of the chart with the time moving, as out/clock.mp4." },
    ],
  });
  await t.usage(61_000);
  // The user says into the turn what to do with the results. If the executors are still at work then, the turn
  // ends here, and eixo wakes Neon with their reports.
  await t.steered();
  if (bothDone(reports)) return neonShows(t);
  await t.say("Noted. I'll show you both as soon as the executors are done.", { wps: 30 });
}

async function neonRestyles(t: Turn) {
  await t.run("cat skills/customize-eixo/SKILL.md", "# Customize eixo\n\nEverything is in files in one folder…\n", { ms: 600 });
  await t.run("cat skills/customize-eixo/plugins.md", "# Plugins of eixo\n\nA plugin is plugins/<name>.lua…\n", { ms: 600 });
  await t.write("plugins/tides.lua", TIDES_PLUGIN, { at: NodePath.join(CONFIG, "plugins", "tides.lua"), ms: 900 });
  await t.write("themes/paper.json", `${JSON.stringify(PAPER, null, 2)}\n`, { at: NodePath.join(CONFIG, "themes", "paper.json"), ms: 600 });
  await t.gate("restyle");
  await t.write(
    "settings.json",
    (before) => `${JSON.stringify(restyled(before.trim() ? JSON.parse(before) : {}), null, 2)}\n`,
    { at: NodePath.join(CONFIG, "settings.json"), ms: 500 },
  );
  await t.run("eixo customize check", "No problems.\n", { ms: 500 });
  await t.usage(88_000);
  await t.say(
    "Done. The theme `paper` and the new bar apply now. `plugins/tides.lua` is code that runs as you, so it waits: type `/reload` to load it. Then `/tides` opens its card.",
    { wps: 30 },
  );
}

async function neonFixes(t: Turn) {
  await t.write("tides/clock.py", realFix, { ms: 500 });
  await t.write(
    "tests/test_clock.py",
    (before) =>
      `${before}\n\ndef test_a_high_tide_after_midnight_says_tomorrow():\n    assert next_high(datetime(2026, 12, 29, 18, 0)) == "04:14 tomorrow"\n`,
    { ms: 400 },
  );
  await t.usage(94_000);
  if (!(await t.ask("python -m pytest -q", "Runs the tests with the evening case"))) return;
  await t.run("python -m pytest -q", testLog(4), { ms: 700 });
  await t.run("python -m tides.clock --at 18:00", "Next high tide: 04:14 tomorrow\n", { ms: 500 });
  await t.todos(plan([1, 2, 3, 4, 5]));
  await t.say("Fixed. The clock reads the next high tide from the table and says its day: **04:14 tomorrow**.", { wps: 28 });
}

async function neon(t: Turn) {
  if (said(t.prompt, /fix it properly/iu)) return neonFixes(t);
  if (said(t.prompt, /Make eixo mine/iu)) return neonRestyles(t);
  // Not a prompt of the user: eixo's word that the executors are done.
  if (bothDone(t.prompt) && !said(t.prompt, /across the team/iu)) return neonShows(t);
  if (said(t.prompt, /across the team/iu)) return neonLeads(t);
  if (said(t.prompt, /quick fix/iu)) return neonQuickFix(t);
  if (said(t.prompt, /review the clock/iu)) return neonReviews(t);
  await t.say("Done.");
}

// ── Inkling 2 Mini, on Pi: the executors of the team. A local model, so it takes its time ────────────────────

async function inklingDraws(t: Turn) {
  await t.usage(5_000);
  await t.sleep(1300);
  await t.run("tail -n 8 data/faro.csv", FILES["data/faro.csv"].trim().split("\n").slice(-8).join("\n") + "\n", { ms: 1100 });
  await t.sleep(600);
  await t.say("Eight rows cover today and tomorrow. I'll plot the curve and mark the two high tides.", { wps: 11 });
  await t.write(
    "tides/chart.py",
    `"""Draws the tides of two days, with the high tides marked."""
import matplotlib.pyplot as plt

from tides.tables import tides


def draw(path="out/tides.png"):
    times, kinds, heights = zip(*tides()[-8:])
    figure, axes = plt.subplots(figsize=(12, 6.2))
    axes.plot(times, heights, linewidth=3)
    for time, kind, height in zip(times, kinds, heights):
        if kind == "high":
            axes.annotate(f"{time:%H:%M}", (time, height))
    figure.savefig(path)


if __name__ == "__main__":
    draw()
`,
    { ms: 2200 },
  );
  await t.usage(8_000);
  await t.run("python -m tides.chart", "wrote out/tides.png (1200x620)\n", { ms: 2600 });
  await t.place("out/tides.png", "tides.png", { ms: 900 });
  await t.run("python -m pytest -q", testLog(3), { ms: 2200 });
  await t.say("The chart is in `out/tides.png`: both high tides are marked, 16:14 today and 04:14 tomorrow.", { wps: 11 });
}

async function inklingRecords(t: Turn) {
  await t.usage(5_000);
  await t.sleep(2000);
  await t.run("ffmpeg -version | head -n 1", "ffmpeg version 8.0.1 Copyright (c) 2000-2026 the FFmpeg developers\n", { ms: 900 });
  await t.write(
    "tides/record.py",
    `"""Records the clock: the chart of two days, with the time moving through it."""
import subprocess

from tides.chart import draw


def record(path="out/clock.mp4", frames=36):
    for frame in range(frames):
        draw(f"out/frames/{frame:03d}.png", now=14 + frame * 15 / frames)
    subprocess.run(["ffmpeg", "-y", "-framerate", "12", "-i", "out/frames/%03d.png", path], check=True)


if __name__ == "__main__":
    record()
`,
    { ms: 2600 },
  );
  await t.usage(8_000);
  await t.run(
    "python -m tides.record",
    Array.from({ length: 36 }, (_, at) => `frame=${String(at + 1).padStart(5)} fps= 12 q=28.0 size=${String(4 + at * 3).padStart(8)}KiB time=00:00:0${(at / 12).toFixed(2)}`).join("\n") +
      "\nwrote out/clock.mp4 (3.0 s)\n",
    { ms: 11_000 },
  );
  await t.place("out/clock.mp4", "clock.mp4", { ms: 800 });
  await t.say("The clip is in `out/clock.mp4`: three seconds of the chart, from 14:00 today to 05:00 tomorrow.", { wps: 12 });
}

async function inkling(t: Turn) {
  // Each executor is told its name, and what the other one does.
  if (said(t.prompt, /You are record\b/u)) return inklingRecords(t);
  if (said(t.prompt, /You are chart\b/u)) return inklingDraws(t);
  await t.say("Ready.");
}

const idle = async (t: Turn) => t.say("Ready.");

const harness = (
  kind: string,
  name: string,
  quota: readonly [number, number],
  models: Harness["models"],
  answer: Harness["answer"],
): Harness => ({ kind, name, title: "Tide clock for Faro", models, contextWindow: 200_000, compactAt: 160_000, quota, answer });

/** The six harnesses of the video. The names of their models are examples: change them here. */
export const HARNESSES: ReadonlyArray<Harness> = [
  harness("claudeAgent", "Claude Code", [19, 36], [{ slug: "claude-opus-5-6", name: "Opus 5.6" }], claude),
  harness("codex", "Codex", [8, 22], [{ slug: "gpt-6-luna", name: "GPT-6 Luna" }], idle),
  harness("cursor", "Cursor", [31, 12], [{ slug: "deepseek-v41-flash-1017", name: "DeepSeek V4.1 Flash" }], idle),
  harness("antigravity", "Antigravity", [5, 9], [{ slug: "gemini-4-neon", name: "Gemini Neon" }], neon),
  harness("pi", "Pi", [0, 0], [{ slug: "inkling-2-mini", name: "Inkling 2 Mini" }], inkling),
  harness("opencode", "OpenCode", [3, 7], [{ slug: "opencode-default", name: "OpenCode" }], idle),
];
