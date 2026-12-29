// What a scene of the storyboard can do: open terminals, type, point and click, and say what the video shows
// around them. Everything it does is kept with its time, for the player.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import { ROOT } from "./sandbox.mjs";
import { Term, sleep } from "./term.mjs";

export class Stage {
  cues = [];
  scenes = [];
  terms = {};
  root = ROOT;
  #started = performance.now();
  #scene = null;
  /** When the line that is spoken now ends, on the clock. */
  #spokenUntil = 0;
  #lineStarted = 0;
  #voices;
  #fast;

  /**
   * @param {{ voices: Map<string, { file: string | null, seconds: number }>, fast?: boolean }} options
   *   `voices` has the length of each spoken line. With `fast` nothing waits for a line to end.
   */
  constructor({ voices, fast = false }) {
    this.#voices = voices;
    this.#fast = fast;
  }

  clock = () => (performance.now() - this.#started) / 1000;

  cue(kind, fields = {}) {
    this.cues.push({ t: this.clock(), kind, ...fields });
  }

  /** A terminal with a program in it. `name` says where the video shows it: main, side, shell or phone. */
  open(name, options) {
    const term = new Term({ name, clock: this.clock, ...options });
    this.terms[name] = term;
    return term;
  }

  pause = sleep;

  /**
   * The next line of the scene: its caption comes up below the window and its voice starts. It waits until the
   * line before it has been said, so a scene can never talk over itself.
   */
  async line(index) {
    await this.spoken();
    const [, voice] = this.#scene.lines[index];
    this.cue("caption", { scene: this.#scene.id, index });
    this.#lineStarted = this.clock();
    if (!voice) return;
    const { file, seconds } = this.#voices.get(voice);
    this.cue("voice", { file: file && NodePath.basename(file), seconds });
    this.#spokenUntil = this.clock() + seconds;
  }

  /** Waits until so many seconds of the line that is spoken now have passed: for what should happen at a word. */
  async at(seconds) {
    const left = this.#lineStarted + seconds - this.clock();
    if (left > 0 && !this.#fast) await sleep(left * 1000);
  }

  /** Waits until the line that is spoken now has ended, and a little longer. */
  async spoken(pause = 0.35) {
    const left = this.#spokenUntil + pause - this.clock();
    if (left > 0 && !this.#fast) await sleep(left * 1000);
  }

  /** The small label over the caption. `own` marks what eixo adds itself; otherwise it is the harness's own. */
  tag(text, { own = false } = {}) {
    this.cue("tag", { text, own });
  }

  /** The camera goes to a part of a terminal, or back to all of it with no area. */
  async look(term, area, { scale, seconds = 0.9, margin = [3, 1] } = {}) {
    if (!area) {
      this.cue("camera", { area: null, seconds });
      return;
    }
    const found = typeof area === "string" ? await term.find(area) : null;
    if (typeof area === "string" && !found) throw new Error(`${term.name}: nothing to look at that says ${area}`);
    const box = found
      ? { col: found.col - margin[0], row: found.row - margin[1], cols: found.end - found.col + 1 + 2 * margin[0], rows: 1 + 2 * margin[1] }
      : area;
    this.cue("camera", { term: term.name, area: box, scale, seconds });
  }

  layout(name, { seconds = 0.9 } = {}) {
    this.cue("layout", { name, seconds });
  }

  /** Which tab of the window is in front: eixo or shell. A terminal learns whether it is looked at. */
  tab(name) {
    this.cue("tab", { name });
    this.terms.main?.focus(name === "eixo");
  }

  /** Clicks a tab of the window, with the pointer. */
  async clickTab(name, { seconds = 0.55 } = {}) {
    this.cue("pointer", { tab: name, seconds });
    await sleep(seconds * 1000 + 120);
    this.cue("click");
    this.tab(name);
  }

  /** Lets a harness go on that waits at `turn.gate(name)`. */
  signal(name) {
    NodeFS.mkdirSync(NodePath.join(this.root, "gates"), { recursive: true });
    NodeFS.writeFileSync(NodePath.join(this.root, "gates", name), "");
  }

  /** What is around a terminal takes the colors of eixo's theme: the `window` on the desk, or the `phone`. */
  chrome(light, frame = "window") {
    this.cue("chrome", { light, frame });
  }

  /** Shows or hides the pane beside eixo. */
  side(open) {
    this.cue("side", { open });
  }

  /** The pointer goes to a cell, as a hand moves a mouse. */
  async point(term, col, row, { seconds = 0.5 } = {}) {
    this.cue("pointer", { term: term.name, col, row, seconds });
    await sleep(seconds * 1000);
    term.hover(col, row);
  }

  hidePointer(hide = true) {
    this.cue("pointer", { hide });
  }

  /** Points at a text, or at a cell, and clicks. */
  async click(term, target, options = {}) {
    let at = target;
    if (typeof target === "string") {
      const found = await term.find(target, options);
      if (!found) throw new Error(`${term.name}: nothing to click that says ${target}\n${await term.text()}`);
      at = { col: found.mid + (options.dx ?? 0), row: found.row + (options.dy ?? 0) };
    }
    await this.point(term, at.col, at.row, options);
    await sleep(options.rest ?? 140);
    this.cue("click");
    await term.click(at.col, at.row);
    return at;
  }

  /** A shortcut, shown as keys in the corner. */
  async keys(term, name) {
    this.cue("keys", { keys: name.split("+").map((part) => part[0].toUpperCase() + part.slice(1)) });
    term.key(name);
  }

  end() {
    this.cue("end");
  }

  /** Runs a scene. It lasts as long as what happens in it, and at least until its last line is said. */
  async play(scene, context) {
    this.#scene = scene;
    const start = this.clock();
    if (scene.lines?.length) await this.line(0);
    await scene.run(context);
    await this.spoken(scene.rest ?? 0.6);
    this.scenes.push({ id: scene.id, start, end: this.clock() });
    return this.clock() - start;
  }

  cast() {
    return {
      scenes: this.scenes,
      cues: this.cues,
      terms: Object.fromEntries(Object.entries(this.terms).map(([name, term]) => [name, term.cast()])),
    };
  }
}
