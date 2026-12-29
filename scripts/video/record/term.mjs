// A terminal that nobody sees, with a program in it: what it prints is kept with its time, and typed keys and
// clicks go in as a terminal would send them.
import { spawn } from "node:child_process";
import * as NodePath from "node:path";
import { fileURLToPath } from "node:url";

import xterm from "@xterm/headless";

const PTY = fileURLToPath(new URL("./pty.py", import.meta.url));

/**
 * The size of a cell in pixels that programs are told, for the size of images. It is the size at which the video
 * draws the letters of the desk's terminals (`FONTS` in the storyboard), so an image has the pixels it shows.
 */
export const CELL = { width: 12, height: 26 };

const KEYS = {
  enter: "\r",
  esc: "\x1b",
  tab: "\t",
  "shift+tab": "\x1b[Z",
  backspace: "\x7f",
  up: "\x1b[A",
  down: "\x1b[B",
  right: "\x1b[C",
  left: "\x1b[D",
  home: "\x1b[H",
  end: "\x1b[F",
  pageup: "\x1b[5~",
  pagedown: "\x1b[6~",
  space: " ",
};

/** `ctrl+f`, `alt+a`, `enter`, or a single character, as the bytes a terminal sends. */
export function keyBytes(name) {
  const lower = name.toLowerCase();
  if (KEYS[lower] !== undefined) return KEYS[lower];
  const ctrl = /^ctrl\+(.)$/u.exec(lower);
  if (ctrl) return String.fromCharCode(ctrl[1].charCodeAt(0) & 0x1f);
  const alt = /^alt\+(.+)$/u.exec(lower);
  if (alt) return `\x1b${keyBytes(alt[1])}`;
  if ([...name].length === 1) return name;
  throw new Error(`no such key: ${name}`);
}

export class Term {
  /** [seconds since the clock started, what was printed] */
  chunks = [];
  exited = null;

  /**
   * @param {{ name: string, cols: number, rows: number, command: string[], env: Record<string, string>, cwd: string,
   *           clock: () => number }} options
   */
  constructor(options) {
    this.name = options.name;
    this.cols = options.cols;
    this.rows = options.rows;
    this.size = [options.cols, options.rows];
    this.clock = options.clock;
    this.screen = new xterm.Terminal({ cols: this.cols, rows: this.rows, allowProposedApi: true, scrollback: 0 });
    this.child = spawn(
      "python3",
      [PTY, String(this.cols), String(this.rows), String(CELL.width), String(CELL.height), ...options.command],
      { cwd: options.cwd, env: options.env, stdio: ["pipe", "pipe", "inherit", "pipe"] },
    );
    this.child.stdout.on("data", (data) => {
      this.chunks.push([this.clock(), data.toString("base64")]);
      this.screen.write(data);
    });
    this.done = new Promise((resolve) => {
      this.child.on("exit", (code) => {
        this.exited = code ?? -1;
        resolve(this.exited);
      });
    });
  }

  /** Another size, as when its window is dragged. */
  resize(cols, rows) {
    this.cols = cols;
    this.rows = rows;
    this.screen.resize(cols, rows);
    this.chunks.push([this.clock(), null, cols, rows]);
    this.child.stdio[3].write(`${cols} ${rows}\n`);
  }

  /** The window of the terminal is looked at, or no longer. */
  focus(on) {
    this.send(on ? "\x1b[I" : "\x1b[O");
  }

  send(bytes) {
    if (this.exited === null) this.child.stdin.write(bytes);
  }

  key(name) {
    this.send(keyBytes(name));
  }

  /** Types as a person does, one character after the other. */
  async type(text, { cps = 28 } = {}) {
    for (const char of text) {
      this.send(char);
      await sleep(1000 / cps);
    }
  }

  paste(text) {
    this.send(`\x1b[200~${text}\x1b[201~`);
  }

  /** A click on a cell, counted from 0. */
  async click(col, row, { button = 0, hold = 70 } = {}) {
    this.send(`\x1b[<${button};${col + 1};${row + 1}M`);
    await sleep(hold);
    this.send(`\x1b[<${button};${col + 1};${row + 1}m`);
  }

  /** The pointer moves over a cell without a button. */
  hover(col, row) {
    this.send(`\x1b[<35;${col + 1};${row + 1}M`);
  }

  async scroll(col, row, lines) {
    for (let i = 0; i < Math.abs(lines); i++) {
      this.send(`\x1b[<${lines < 0 ? 64 : 65};${col + 1};${row + 1}M`);
      await sleep(30);
    }
  }

  /** The rows of the screen as text, once all that was printed is on it. */
  async lines() {
    await new Promise((resolve) => this.screen.write("", resolve));
    const buffer = this.screen.buffer.active;
    const rows = [];
    for (let y = 0; y < this.rows; y++) rows.push(buffer.getLine(buffer.baseY + y)?.translateToString(true) ?? "");
    return rows;
  }

  async text() {
    return (await this.lines()).join("\n");
  }

  /** Where a text is on the screen: its first cell and its middle. Wide characters before it count twice. */
  async find(needle, { nth = 0, fromRow = 0, toRow = this.rows } = {}) {
    await new Promise((resolve) => this.screen.write("", resolve));
    const buffer = this.screen.buffer.active;
    let seen = 0;
    for (let y = fromRow; y < Math.min(toRow, this.rows); y++) {
      const line = buffer.getLine(buffer.baseY + y);
      if (!line) continue;
      // The text of the row, and for each of its characters the column it starts in.
      let text = "";
      const columns = [];
      for (let x = 0; x < this.cols; x++) {
        const cell = line.getCell(x);
        if (!cell || cell.getWidth() === 0) continue;
        const chars = cell.getChars() || " ";
        for (let i = 0; i < chars.length; i++) columns.push(x);
        text += chars;
      }
      let from = 0;
      for (;;) {
        const at = text.indexOf(needle, from);
        if (at < 0) break;
        if (seen === nth) {
          const col = columns[at];
          const end = columns[Math.min(at + needle.length, columns.length) - 1];
          return { col, row: y, mid: Math.floor((col + end) / 2), end };
        }
        seen += 1;
        from = at + 1;
      }
    }
    return null;
  }

  /** Waits until a text is on the screen, or a function of the screen's text says so. */
  async waitFor(what, { timeout = 15_000, gone = false } = {}) {
    const deadline = Date.now() + timeout;
    for (;;) {
      const text = await this.text();
      const there = typeof what === "function" ? what(text) : what instanceof RegExp ? what.test(text) : text.includes(what);
      if (there !== gone) return;
      if (this.exited !== null) throw new Error(`${this.name} ended (${this.exited}) while waiting for ${what}\n${text}`);
      if (Date.now() > deadline) throw new Error(`${this.name}: no ${gone ? "end of " : ""}${what} in ${timeout} ms\n${text}`);
      await sleep(25);
    }
  }

  /** Clicks on a text. */
  async clickOn(needle, options = {}) {
    const at = await this.find(needle, options);
    if (!at) throw new Error(`${this.name}: nothing to click that says ${needle}\n${await this.text()}`);
    await this.click(at.mid + (options.dx ?? 0), at.row + (options.dy ?? 0));
    return at;
  }

  async close() {
    if (this.exited !== null) return;
    this.child.stdin.end();
    await Promise.race([this.done, sleep(1500)]);
    if (this.exited === null) this.child.kill("SIGKILL");
  }

  /** What the video needs of it. */
  cast() {
    return { name: this.name, cols: this.size[0], rows: this.size[1], cell: CELL, chunks: this.chunks };
  }
}

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export const here = (relative) => NodePath.resolve(fileURLToPath(new URL(".", import.meta.url)), relative);
