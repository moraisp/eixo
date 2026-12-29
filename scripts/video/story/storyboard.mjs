// The storyboard of the video: what happens in each scene, what is said, and what is written below it.
//
// Change it here, record again (`npm run record`) and render (`npm run render`). Only a caption needs no new
// recording. What the agents answer is in `harnesses.ts`, the project they work on in `project.mjs`.
//
// A scene has `lines`, each a caption and what the voice says, and `run`, which does what a person would:
// `stage.click`, `stage.keys` and `term.type`. `stage.line(n)` starts the n-th line, after the one before it has
// been said, so the video takes the time that its words need. `term.waitFor(text)` waits until eixo shows
// something, so a scene never runs ahead of the screen. Around the terminals, `stage.tag` sets the small label,
// `stage.look` moves the camera, and `stage.layout` and `stage.tab` say what is in front.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import { sleep } from "../record/term.mjs";
import { FILES, assets, settings } from "./project.mjs";

/** The sizes of the letters in each terminal of the video, in pixels. */
export const FONTS = { main: 20, side: 20, shell: 20, phone: 17 };

/** Columns and rows of the terminals. With a pane at the side, eixo keeps `split` columns. */
export const SIZE = { main: [116, 30], split: 71, phone: [44, 36] };

/**
 * Who speaks. `name` is a voice of Kokoro (af_heart, af_bella, am_michael, am_fenrir, bm_george, bf_emma, …),
 * and `say` gives words that it would read wrong their sounds, in IPA.
 */
export const VOICE = { name: "af_heart", speed: 1, say: { eixo: "ˈeɪʃu" } };

export const END = {
  claim: "Six agents. Their own sign-ins, tools and compaction. One terminal. Written in Rust.",
  install: "curl -fsSL https://raw.githubusercontent.com/moraisp/eixo/main/scripts/install.sh | bash",
};

/** Variables of the daemon and of everything in the terminals. */
export const ENV = { CURSOR_API_KEY: "video", PS1: "\\[\\e[36m\\]tides\\[\\e[0m\\] \\[\\e[35m\\]❯\\[\\e[0m\\] " };
const SHELL = ["bash", "--norc", "--noprofile", "-i"];

/** Sets up the project and eixo's settings, and opens the terminals: each starts as a shell in the project. */
export async function prepare(context) {
  const { stage, sandbox, eixo } = context;
  sandbox.project(FILES);
  NodeFS.symlinkSync(eixo, NodePath.join(sandbox.paths.bin, "eixo"));
  sandbox.writeConfig("settings.json", settings(sandbox.paths.bin));
  assets(NodePath.join(sandbox.ROOT, "assets"));
  context.terminal = (name, [cols, rows]) =>
    stage.open(name, { cols, rows, cwd: sandbox.paths.project, env: sandbox.environment(ENV), command: SHELL });
  context.main = context.terminal("main", SIZE.main);
  context.shell = context.terminal("shell", SIZE.main);
  context.phone = context.terminal("phone", SIZE.phone);
  for (const term of [context.main, context.shell, context.phone]) await term.waitFor("❯");
}

/**
 * What eixo's hook was called with for an executor: `started` when it began, `open` when it was clicked. With it
 * comes the command that shows the executor in a pane.
 */
async function paneRequest(sandbox, action, executor, timeout = 8000) {
  const file = NodePath.join(sandbox.ROOT, "panes.tsv");
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const lines = NodeFS.existsSync(file) ? NodeFS.readFileSync(file, "utf8").trim().split("\n") : [];
    const found = lines
      .map((line) => line.split("\t"))
      .find(([did, , label, command]) => did === action && label?.startsWith(executor) && command);
    if (found) return { id: found[1], label: found[2], command: found[3] };
    await sleep(40);
  }
  throw new Error(`the hook asked for no pane\n${NodeFS.existsSync(file) ? NodeFS.readFileSync(file, "utf8") : "(no panes.tsv)"}`);
}

/** Where the icon of the harness is in the bar: right before the model. */
async function harnessIcon(term) {
  const model = await term.find("[", { fromRow: term.rows - 2 });
  if (!model) throw new Error(`${term.name}: no model in the bar`);
  return { col: model.col - 3, row: model.row };
}

/** Chooses a row of a menu: one click selects it, a second one on the same row takes it. */
async function pick(stage, term, text, options = {}) {
  const at = await stage.click(term, text, { seconds: 0.45, ...options });
  await sleep(350);
  await stage.click(term, at, { seconds: 0.05 });
}

/** Empties the input box. */
async function clear(term) {
  term.key("ctrl+a");
  term.key("backspace");
  await sleep(200);
}

/** Types a prompt and sends it. */
async function ask(term, text, { cps = 34 } = {}) {
  await term.type(text, { cps });
  await sleep(250);
  term.key("enter");
}

/** Rows of a terminal from `first`, counted from the bottom if negative, as an area for the camera. */
const rows = (term, first, count) => ({ col: 0, row: first < 0 ? term.rows + first : first, cols: term.cols, rows: count });

export const SCENES = [
  {
    id: "harnesses",
    lines: [
      [
        "Six coding agents. *One terminal.*",
        "This is eixo. One terminal for the coding agents you already use: Antigravity, Claude Code, Codex, Cursor, Pi, and OpenCode.",
      ],
    ],
    async run({ stage, main }) {
      await sleep(300);
      await main.type("eixo", { cps: 12 });
      await sleep(200);
      main.key("enter");
      await main.waitFor("eixo ready");
      await sleep(500);
      await stage.click(main, await harnessIcon(main), { seconds: 0.6 });
      await main.waitFor("Switch Harness");
      await stage.look(main, "Grok Build (Cursor)", { scale: 1.3, seconds: 0.8 });
      // The pointer goes down the list as the names are said.
      await stage.at(4.3);
      for (const name of ["Antigravity (agy)", "Claude Code", "Codex", "Grok Build (Cursor)", "Pi", "OpenCode"]) {
        const row = await main.find(name);
        await stage.point(main, row.col + 3, row.row, { seconds: 0.35 });
        await sleep(330);
      }
      await stage.spoken(0.2);
      await pick(stage, main, "Claude Code");
      await main.waitFor("Opus 5.6");
      await stage.look(main, null, { seconds: 0.7 });
      await sleep(500);
    },
  },
  {
    id: "todos",
    lines: [
      ["The agent *starts while you type*.", "Type your prompt. The agent is already starting while you do."],
      ["Native first: *Claude's own todo list*.", "What an agent can do itself stays native. This is Claude's own todo list."],
    ],
    async run({ stage, main }) {
      await stage.click(main, "Ask anything", { seconds: 0.4 });
      await ask(main, "Add a tide clock for Faro, with a chart and a screen recording.", { cps: 30 });
      stage.hidePointer();
      await main.waitFor("Tasks");
      await stage.line(1);
      stage.tag("Claude's own todo list");
      await stage.look(main, rows(main, -13, 13), { scale: 1.25 });
      await main.waitFor("Created tests/test_clock.py");
    },
  },
  {
    id: "osc",
    lines: [
      ["Look away. *Your multiplexer knows* when it needs you.", "Switch to another tab. Your terminal multiplexer still knows when the agent needs you."],
      ["*Plain OSC sequences.* No plugin.", "eixo reports its state in plain OSC escape sequences, so there is nothing to install."],
      ["Permissions map to *the agent's own modes*.", "Approve once, or for the session. The permission modes are one click away, and map to the agent's own."],
    ],
    async run({ stage, main, shell }) {
      stage.tag("");
      await stage.look(main, null, { seconds: 0.7 });
      stage.hidePointer(false);
      await stage.clickTab("shell");
      await sleep(400);
      await shell.type("git status --short", { cps: 26 });
      shell.key("enter");
      await sleep(900);
      stage.signal("tests");
      await stage.line(1);
      await stage.spoken(0.3);
      await stage.clickTab("eixo");
      await main.waitFor("Allow for session");
      await stage.line(2);
      await sleep(900);
      await stage.click(main, "Allow for session", { seconds: 0.5 });
      await main.waitFor("Ran python -m pytest", { timeout: 6000 });
      await sleep(600);
      stage.tag("mapped to Claude's own permissions");
      // The mode, in the corner of the input box.
      await stage.click(main, "Ask", { fromRow: main.rows - 3, seconds: 0.5 });
      await main.waitFor("Permissions");
      await sleep(1100);
      await stage.click(main, "Edits in the project", { seconds: 0.45 });
      await sleep(350);
      if ((await main.text()).includes("Permissions")) await stage.click(main, "Edits in the project", { seconds: 0.05 });
      await main.waitFor("Permissions", { gone: true });
    },
  },
  {
    id: "sudo",
    lines: [
      [
        "A password goes *to the command*, never to the agent.",
        "When a command needs your password, you see exactly what will run. The password goes to the command, never to the agent.",
      ],
    ],
    async run({ stage, main }) {
      stage.tag("");
      stage.signal("install");
      await main.waitFor("[SECRET]", { timeout: 8000 });
      stage.hidePointer();
      const card = await main.find("[SECRET]");
      await stage.look(main, rows(main, card.row - 1, 13), { scale: 1.16 });
      await stage.at(3.6);
      await main.type("correct-horse-battery", { cps: 9 });
      await stage.spoken(0.1);
      main.key("enter");
      await main.waitFor("ffmpeg is in", { timeout: 8000 });
      await stage.look(main, null, { seconds: 0.7 });
      await sleep(600);
    },
  },
  {
    id: "handoff",
    lines: [
      ["The context fills. *It compacts by itself.*", "When the context fills up, it compacts by itself. That is Claude's own compaction, not a copy of it."],
      ["Hand the conversation to *another agent*.", "Want a second opinion? Hand the whole conversation to another agent."],
      ["A second opinion *finds the bug*.", "Gemini Neon reads what Claude wrote, and finds a time that cannot exist."],
    ],
    async run({ stage, main }) {
      stage.tag("Claude's own compaction");
      const gauge = await main.find("%", { fromRow: main.rows - 2 });
      await stage.look(main, { col: gauge.col - 54, row: gauge.row - 10, cols: 84, rows: 11 }, { scale: 1.35, seconds: 0.8 });
      await sleep(500);
      stage.signal("compact");
      await main.waitFor("Compacted 161K", { timeout: 15000 });
      await main.waitFor("Idle");
      await stage.spoken(0.2);
      stage.tag("");
      await stage.look(main, null, { seconds: 0.6 });
      await stage.line(1);
      stage.hidePointer(false);
      await stage.click(main, await harnessIcon(main), { seconds: 0.5 });
      await main.waitFor("Switch Harness");
      await sleep(900);
      await pick(stage, main, "Antigravity (agy)");
      await main.waitFor("Switched to antigravity");
      await stage.spoken(0);
      await ask(main, "Review the clock.");
      await stage.line(2);
      await main.waitFor("is not a time", { timeout: 10000 });
      await stage.look(main, "28:14", { scale: 1.35, margin: [22, 4], seconds: 0.7 });
      await main.waitFor("Idle");
    },
  },
  {
    id: "rollback",
    lines: [
      [
        "Wrong fix? *Roll back the turn and the files.*",
        "A quick fix only hides it? Click the message and roll back: the turn, and the files it changed.",
      ],
    ],
    async run({ stage, main }) {
      await stage.look(main, null, { seconds: 0.5 });
      await ask(main, "Quick fix.", { cps: 22 });
      await main.waitFor("hides the bug", { timeout: 10000 });
      await main.waitFor("Idle");
      await sleep(900);
      await stage.click(main, "Quick fix.", { seconds: 0.5 });
      await main.waitFor("Message Actions");
      await sleep(900);
      await stage.click(main, "Rollback files & conversation", { seconds: 0.45 });
      await main.waitFor("Step 1/2");
      const dialog = await main.find("Rollback Files & Conversation");
      await stage.look(main, { col: dialog.col - 4, row: dialog.row - 1, cols: 74, rows: 20 }, { scale: 1.16, seconds: 0.6 });
      await sleep(900);
      await stage.click(main, "Continue to final confirmation", { seconds: 0.45 });
      await main.waitFor("Step 2/2");
      await sleep(1000);
      await stage.click(main, "Roll back files & conversation now", { seconds: 0.45 });
      await main.waitFor("Rolled back 1 file");
      await stage.look(main, null, { seconds: 0.6 });
      await sleep(1200);
    },
  },
  {
    id: "team",
    lines: [
      ["Or run *a team*: Neon leads two Pi executors.", "For bigger jobs, turn on a team. Here, Gemini Neon leads two executors on Pi, running a local model."],
      ["Click one. It opens *in a pane of your multiplexer*.", "Click an executor, and a hook opens it in a pane of your multiplexer, so you can watch it work."],
    ],
    async run(context) {
      const { stage, main, sandbox } = context;
      // The rollback put the prompt back into the input box.
      await clear(main);
      await main.type("/team on", { cps: 14 });
      await sleep(600);
      main.key("enter");
      await main.waitFor("TEAM");
      await sleep(700);
      await ask(main, "Split the chart and the recording across the team.", { cps: 32 });
      stage.tag("the one thing eixo adds itself", { own: true });
      await main.waitFor("exec · record", { timeout: 10000 });
      // eixo ran its hook as the executor started. What a multiplexer would do with it is done here: a pane with
      // the command it got, kept in the background until the executor is clicked.
      const pane = await paneRequest(sandbox, "started", "chart");
      context.side = stage.open("side", {
        cols: SIZE.main[0] - SIZE.split - 3,
        rows: main.rows,
        cwd: sandbox.paths.project,
        env: sandbox.environment(ENV),
        command: ["sh", "-c", pane.command],
      });
      const agents = await main.find("Agents 2");
      await stage.look(main, rows(main, agents.row - 2, 10), { scale: 1.2 });
      await stage.line(1);
      stage.tag("");
      await sleep(900);
      await stage.look(main, null, { seconds: 0.6 });
      await stage.click(main, "exec · chart", { seconds: 0.5 });
      await paneRequest(sandbox, "open", "chart");
      main.resize(SIZE.split, main.rows);
      stage.side(true);
    },
  },
  {
    id: "ui",
    lines: [
      ["*Written in Rust.* It draws only when something changes.", "eixo is written in Rust. It draws only when something changes, and loads output only when you open it."],
      ["Enter queues. Enter again *steers the running turn*.", "Keep typing while it works. Enter queues your prompt. Enter again steers the turn that is running."],
    ],
    async run({ stage, main }) {
      stage.hidePointer();
      await stage.at(2.4);
      await stage.keys(main, "ctrl+t");
      await sleep(1700);
      await stage.keys(main, "ctrl+t");
      await stage.line(1);
      stage.hidePointer(false);
      await stage.click(main, "Type a follow-up", { seconds: 0.45 });
      await main.type("Show me both when they are done.", { cps: 26 });
      await sleep(500);
      main.key("enter");
      await main.waitFor("Queued");
      await stage.at(5.4);
      main.key("enter");
      await sleep(1200);
    },
  },
  {
    id: "media",
    lines: [
      ["Charts and video, *right in the conversation*.", "Results are not just text. Charts, images and video show up right in the conversation."],
    ],
    async run(context) {
      const { stage, main, side } = context;
      await main.waitFor("Both are done", { timeout: 40000 });
      await side.close();
      stage.side(false);
      main.resize(...SIZE.main);
      await sleep(400);
      // The lists of the team and of the todos fold to one row each, to make room.
      await stage.click(main, "click to collapse", { nth: 1, seconds: 0.4 });
      await sleep(250);
      await stage.click(main, "click to collapse", { seconds: 0.3 });
      await sleep(250);
      stage.signal("show");
      const chart = await main.waitFor("Open original", { timeout: 20000 }).then(() => main.find("Open original"));
      await stage.look(main, rows(main, Math.max(0, chart.row - 17), 19), { scale: 1.18, seconds: 0.7 });
      await sleep(2600);
      stage.signal("clip");
      await main.waitFor("0.0/3.0s", { timeout: 20000 });
      await sleep(500);
      await stage.click(main, "▶ Play", { seconds: 0.45 });
      await sleep(3200);
      await main.waitFor("Idle");
      await stage.look(main, null, { seconds: 0.6 });
    },
  },
  {
    id: "customize",
    lines: [
      ["Ask your agent to *make eixo yours*. It ships the skill.", "eixo ships a skill, so your agent knows how to change it. Ask for a theme, a bar of your own, even a plugin."],
      ["The look changes at once. *Plugins wait for /reload.*", "The theme and the bar apply at once. A plugin is code, so it waits for your reload."],
      ["Your own plugin: *an item in the bar, and a card*.", "And there it is: the next tide in the bar, with a card of its own."],
    ],
    async run({ stage, main }) {
      stage.hidePointer();
      await ask(main, "Make eixo mine: a light theme, and the next tide in my bar.", { cps: 30 });
      await main.waitFor("Created themes/paper.json", { timeout: 10000 });
      await stage.line(1);
      stage.signal("restyle");
      await main.waitFor("Edited settings.json", { timeout: 10000 });
      stage.chrome(true);
      await main.waitFor("Idle");
      await stage.spoken(0.3);
      await main.type("/reload", { cps: 12 });
      await sleep(500);
      main.key("enter");
      await main.waitFor("tide ", { timeout: 15000 });
      await stage.line(2);
      await sleep(900);
      stage.hidePointer(false);
      await stage.click(main, "tide ", { fromRow: main.rows - 2, seconds: 0.5 });
      const card = await main.waitFor("Tides at Faro").then(() => main.find("Tides at Faro"));
      await stage.look(main, { col: card.col - 12, row: card.row - 3, cols: 64, rows: 14 }, { scale: 1.4, seconds: 0.7 });
      await stage.spoken(1.2);
      main.key("esc");
      await stage.look(main, null, { seconds: 0.6 });
      await sleep(500);
    },
  },
  {
    id: "phone",
    lines: [
      ["Leave the desk. *Pick it up on your phone.*", "Leaving your desk? Quit, and pick the same conversation up on your phone."],
      ["Narrow screens and taps *just work*.", "It fits a narrow screen, and everything you clicked, you can tap."],
    ],
    async run({ stage, main, phone }) {
      stage.hidePointer();
      await sleep(600);
      await stage.keys(main, "ctrl+d");
      await main.waitFor("❯");
      stage.chrome(false);
      stage.layout("phone");
      await sleep(1100);
      await phone.type("eixo -c", { cps: 10 });
      await sleep(250);
      phone.key("enter");
      await phone.waitFor("Ask anything");
      stage.chrome(true, "phone");
      await stage.spoken(0);
      await ask(phone, "Now fix it properly.", { cps: 18 });
      await stage.line(1);
      await phone.waitFor("Run command", { timeout: 10000 });
      // The pointer is a finger here: it comes up beside the card, not from the desk.
      const allow = await phone.find("Allow");
      await stage.point(phone, allow.col + 22, allow.row + 3, { seconds: 0.01 });
      stage.hidePointer(false);
      await sleep(900);
      await stage.click(phone, "Allow", { seconds: 0.5 });
      await sleep(500);
      stage.hidePointer();
      await phone.waitFor("04:14 tomorrow", { timeout: 10000 });
      await phone.waitFor("Idle");
      await sleep(1500);
    },
  },
  {
    id: "end",
    rest: 1.4,
    lines: [["", "eixo. Six agents, with their own sign-ins, tools and compaction. One terminal."]],
    async run({ stage }) {
      stage.hidePointer();
      stage.end();
    },
  },
];
