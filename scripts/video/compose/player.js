// Shows the recording at a given time of the video: `seek(seconds)` puts every terminal, the pointer, the captions
// and the camera where they are at that time. The renderer asks for one frame after the other; in a browser the
// same page plays it.
/* global Terminal */

const FONT = `"JetBrainsMono Nerd Font", "JetBrains Mono", "DejaVu Sans Mono", monospace`;
const STAGE = { width: 1920, height: 1080 };
/** Where the camera puts what it looks at. */
const LOOK_AT = { x: 960, y: 462 };

const DARK = {
  background: "#0c0f16",
  foreground: "#d5dbe6",
  cursor: "#d5dbe6",
  cursorAccent: "#0c0f16",
  selectionBackground: "#2a3350",
  black: "#1b1f2a",
  red: "#f7768e",
  green: "#9ece6a",
  yellow: "#e0af68",
  blue: "#7aa2f7",
  magenta: "#bb9af7",
  cyan: "#7dcfff",
  white: "#c0caf5",
  brightBlack: "#565f7a",
  brightRed: "#ff8fa3",
  brightGreen: "#b5e08a",
  brightYellow: "#f0c483",
  brightBlue: "#93b5ff",
  brightMagenta: "#cdb4ff",
  brightCyan: "#a4e1ff",
  brightWhite: "#e6ebf7",
};

const clamp = (value, low = 0, high = 1) => Math.min(high, Math.max(low, value));
const ease = (p) => {
  const x = clamp(p);
  return x < 0.5 ? 4 * x * x * x : 1 - Math.pow(-2 * x + 2, 3) / 2;
};
const out = (p) => 1 - Math.pow(1 - clamp(p), 3);
const mix = (a, b, p) => a + (b - a) * p;
const mixAll = (a, b, p) => Object.fromEntries(Object.keys(b).map((key) => [key, mix(a[key] ?? b[key], b[key], p)]));
const bytesOf = (base64) => Uint8Array.from(atob(base64), (char) => char.charCodeAt(0));
const latin1 = (bytes) => {
  let text = "";
  for (let i = 0; i < bytes.length; i += 8192) text += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return text;
};

/**
 * A value that cues move: each cue starts a move from wherever the value is at that moment.
 * @param cues `{t, to, seconds}` in order of time
 */
function follow(cues, time, start, blend = mixAll, curve = ease) {
  let from = start;
  let to = start;
  let since = -1e9;
  let seconds = 1;
  for (const cue of cues) {
    if (cue.t > time) break;
    from = blend(from, to, curve((cue.t - since) / seconds));
    to = cue.to;
    since = cue.t;
    seconds = Math.max(0.001, cue.seconds ?? 0.7);
  }
  return blend(from, to, curve((time - since) / seconds));
}

const latest = (cues, time) => {
  let found = null;
  for (const cue of cues) {
    if (cue.t > time) break;
    found = cue;
  }
  return found;
};

/** One terminal of the recording, drawn by xterm.js, with the images that the program placed. */
class TermView {
  constructor(name, spec, host, fontSize) {
    this.name = name;
    this.spec = spec;
    this.host = host;
    this.fontSize = fontSize;
    this.ops = prepare(spec.chunks);
    this.build();
  }

  build() {
    this.host.replaceChildren();
    this.cols = this.spec.cols;
    this.rows = this.spec.rows;
    this.term = new Terminal({
      cols: this.cols,
      rows: this.rows,
      fontFamily: FONT,
      fontSize: this.fontSize,
      lineHeight: 1,
      scrollback: 0,
      cursorBlink: false,
      cursorStyle: "bar",
      cursorInactiveStyle: "bar",
      disableStdin: true,
      allowProposedApi: true,
      drawBoldTextInBrightColors: false,
      minimumContrastRatio: 1,
      theme: DARK,
    });
    this.term.open(this.host);
    this.layer = document.createElement("div");
    this.layer.className = "images";
    this.host.append(this.layer);
    this.images = new Map();
    this.placed = new Map();
    this.sending = null;
    this.next = 0;
    this.applied = 0;
  }

  cell() {
    const screen = this.host.querySelector(".xterm-screen");
    return { width: screen.offsetWidth / this.cols, height: screen.offsetHeight / this.rows };
  }

  /** Brings the terminal to what it showed at `time`. Going back starts again from nothing. */
  async seek(time) {
    if (this.next > 0 && this.ops[this.next - 1].t > time) this.build();
    let written = null;
    while (this.next < this.ops.length && this.ops[this.next].t <= time) {
      const op = this.ops[this.next++];
      if (op.bytes) written = new Promise((done) => this.term.write(op.bytes, done));
      else if (op.size) {
        await written;
        [this.cols, this.rows] = op.size;
        this.term.resize(this.cols, this.rows);
        this.clearImages();
      } else if (op.image) this.graphics(op.image);
    }
    await written;
    const changed = this.applied !== this.next;
    this.applied = this.next;
    return changed;
  }

  clearImages() {
    this.placed.clear();
    this.layer.replaceChildren();
  }

  /** The part of Kitty's graphics protocol that eixo uses: send a PNG, place it on cells, take it away. */
  graphics({ keys, data, row, col }) {
    if (this.sending && keys.a === undefined && keys.i === undefined) {
      this.sending.data += data;
      if (keys.m !== "1") this.store();
      return;
    }
    const action = keys.a ?? "t";
    if (action === "t" || action === "T") {
      this.sending = { id: keys.i, data };
      if (keys.m !== "1") this.store();
    } else if (action === "p") {
      this.place(keys, row, col);
    } else if (action === "d") {
      const kind = keys.d ?? "a";
      if (kind === "a" || kind === "A") this.clearImages();
      for (const [key, placement] of this.placed) {
        const [id, placementId] = key.split("/");
        const hit = kind.toLowerCase() === "i" && id === keys.i && (keys.p === undefined || placementId === keys.p);
        if (hit) {
          placement.remove();
          this.placed.delete(key);
        }
      }
      if (kind === "I") this.images.delete(keys.i);
    }
  }

  store() {
    const { id, data } = this.sending;
    this.sending = null;
    const png = bytesOf(data);
    const view = new DataView(png.buffer);
    this.images.set(id, {
      url: URL.createObjectURL(new Blob([png], { type: "image/png" })),
      width: view.getUint32(16),
      height: view.getUint32(20),
    });
  }

  place(keys, row, col) {
    const image = this.images.get(keys.i);
    if (!image || row === undefined) return;
    const key = `${keys.i}/${keys.p ?? "0"}`;
    this.placed.get(key)?.remove();
    const cell = this.cell();
    const crop = {
      y: Number(keys.y ?? 0),
      width: Number(keys.w ?? image.width) || image.width,
      height: Number(keys.h ?? 0) || image.height - Number(keys.y ?? 0),
    };
    const height = Number(keys.r ?? 1) * cell.height;
    const width = keys.c ? Number(keys.c) * cell.width : (height * crop.width) / crop.height;
    const scale = { x: width / crop.width, y: height / crop.height };
    const element = document.createElement("div");
    Object.assign(element.style, {
      left: `${(col - 1) * cell.width}px`,
      top: `${(row - 1) * cell.height}px`,
      width: `${width}px`,
      height: `${height}px`,
      backgroundImage: `url(${image.url})`,
      backgroundSize: `${image.width * scale.x}px ${image.height * scale.y}px`,
      backgroundPosition: `0 ${-crop.y * scale.y}px`,
    });
    this.layer.append(element);
    this.placed.set(key, element);
  }
}

/**
 * What a terminal printed, as steps in order: text for xterm.js, images, and new sizes. A step that ends in the
 * middle of a frame gets the time at which the frame was complete, so no half-drawn screen is ever shown.
 */
function prepare(chunks) {
  const ops = [];
  let carry = new Uint8Array(0);
  for (const [t, data, cols, rows] of chunks) {
    if (data === null) {
      ops.push({ t, size: [cols, rows] });
      continue;
    }
    const fresh = bytesOf(data);
    const bytes = new Uint8Array(carry.length + fresh.length);
    bytes.set(carry);
    bytes.set(fresh, carry.length);
    let from = 0;
    let at = 0;
    carry = new Uint8Array(0);
    while (at < bytes.length) {
      if (bytes[at] !== 0x1b || (bytes[at + 1] !== 0x5f && bytes[at + 1] !== 0x5d)) {
        at += 1;
        continue;
      }
      // A string for the terminal (an image) or for the window (a title, a state): find where it ends.
      const image = bytes[at + 1] === 0x5f;
      let end = -1;
      for (let i = at + 2; i < bytes.length; i++) {
        if (bytes[i] === 0x1b && bytes[i + 1] === 0x5c) {
          end = i + 2;
          break;
        }
        if (!image && bytes[i] === 0x07) {
          end = i + 1;
          break;
        }
      }
      if (end < 0) {
        carry = bytes.slice(at);
        break;
      }
      if (image) {
        if (at > from) ops.push({ t, bytes: bytes.slice(from, at) });
        const body = latin1(bytes.subarray(at + 3, end - 2));
        const split = body.indexOf(";");
        const control = split < 0 ? body : body.slice(0, split);
        const keys = Object.fromEntries(control.split(",").map((pair) => pair.split("=")));
        // eixo puts the cursor where the image goes, right before it.
        const before = latin1(bytes.subarray(Math.max(from, at - 12), at));
        const where = /\x1b\[(\d+);(\d+)H$/u.exec(before);
        ops.push({
          t,
          image: { keys, data: split < 0 ? "" : body.slice(split + 1), row: where && Number(where[1]), col: where && Number(where[2]) },
        });
        from = end;
      }
      at = end;
    }
    const until = bytes.length - carry.length;
    if (until > from) ops.push({ t, bytes: bytes.slice(from, until) });
  }

  let waiting = [];
  let drawing = false;
  for (const op of ops) {
    if (op.bytes) {
      const text = latin1(op.bytes);
      const begins = text.lastIndexOf("\x1b[?2026h");
      const ends = text.lastIndexOf("\x1b[?2026l");
      if (begins >= 0 || ends >= 0) drawing = begins > ends;
    }
    waiting.push(op);
    if (!drawing) {
      for (const held of waiting) held.t = op.t;
      waiting = [];
    }
  }
  return ops;
}

/** What a program told the window around it: its title, its state, its progress, and what it wants noticed. */
function windowNotes(ops) {
  const notes = [];
  for (const op of ops) {
    if (!op.bytes) continue;
    const text = new TextDecoder().decode(op.bytes);
    for (const [, code, rest] of text.matchAll(/\x1b\](\d+);([^\x07\x1b]*)(?:\x07|\x1b\\)/gu)) {
      if (code === "0" || code === "2") notes.push({ t: op.t, kind: "title", text: rest });
      else if (code === "7501") {
        const fields = Object.fromEntries(rest.split(":").map((pair) => [pair.split("=")[0], pair.split("=").slice(1).join("=")]));
        if (!fields.id) notes.push({ t: op.t, kind: "state", fields });
      } else if (code === "9" && rest.startsWith("4;")) notes.push({ t: op.t, kind: "progress", state: rest.split(";")[1] });
      else if (code === "777") {
        const [, title, ...body] = rest.split(";");
        notes.push({ t: op.t, kind: "notify", title, body: body.join(";") });
      } else if (code === "9") {
        const [title, ...body] = rest.split(": ");
        notes.push({ t: op.t, kind: "notify", title, body: body.join(": ") });
      } else if (code === "99") {
        const body = rest.slice(rest.indexOf(";") + 1);
        if (rest.includes("p=body")) notes.push({ t: op.t, kind: "notify-body", body });
        else notes.push({ t: op.t, kind: "notify", title: body, body: "" });
      }
    }
  }
  // Some terminals get the title and the text of a notice in two parts.
  for (let i = notes.length - 1; i > 0; i--) {
    if (notes[i].kind !== "notify-body") continue;
    const head = notes.slice(0, i).findLast((note) => note.kind === "notify");
    if (head) head.body = notes[i].body;
    notes.splice(i, 1);
  }
  return notes;
}

class Player {
  constructor(cast, board) {
    this.cast = cast;
    this.board = board;
    this.stage = document.getElementById("stage");
    this.scenes = this.timeScenes();
    this.duration = this.scenes.at(-1).until;
    this.terms = {};
    for (const [name, spec] of Object.entries(cast.terms)) {
      const host = document.querySelector(`.term[data-term="${name}"]`);
      if (!host) continue;
      for (const chunk of spec.chunks) chunk[0] = this.videoTime(chunk[0]);
      this.terms[name] = new TermView(name, spec, host, board.fonts[name] ?? board.fonts.main);
    }
    this.cues = cast.cues.map((cue) => ({ ...cue, t: this.videoTime(cue.t) })).sort((a, b) => a.t - b.t);
    /** When each spoken line starts, for whoever puts the sound under the frames. */
    this.voices = this.cues.filter((cue) => cue.kind === "voice" && cue.file).map(({ t, file }) => ({ t, file }));
    this.notes = this.terms.main ? windowNotes(this.terms.main.ops) : [];
    this.of = (kind) => this.cues.filter((cue) => cue.kind === kind);
    this.tracks = {
      caption: this.of("caption"),
      tag: this.of("tag"),
      camera: this.of("camera"),
      layout: this.of("layout"),
      pointer: this.of("pointer"),
      click: this.of("click"),
      keys: this.of("keys"),
      tab: this.of("tab"),
      side: this.of("side"),
      chrome: this.of("chrome"),
      end: this.of("end"),
    };
    this.buildProgress();
    this.last = "";
  }

  /** When each scene is in the video: as long as it took when it was recorded. */
  timeScenes() {
    const first = this.cast.scenes[0].start;
    return this.cast.scenes.map((scene) => ({
      ...scene,
      captions: this.board.scenes.find((candidate) => candidate.id === scene.id)?.captions ?? [],
      from: scene.start - first,
      until: scene.end - first,
      seconds: scene.end - scene.start,
    }));
  }

  /** What was before the first scene, such as the terminals starting, is there at once. */
  videoTime(recorded) {
    return clamp(recorded - this.cast.scenes[0].start, 0, this.duration);
  }

  buildProgress() {
    const bar = document.getElementById("progress");
    bar.replaceChildren(
      ...this.scenes.map((scene) => {
        const part = document.createElement("i");
        part.style.flex = String(scene.seconds);
        part.append(document.createElement("b"));
        return part;
      }),
    );
  }

  /** Where a cell of a terminal is on the stage, before the camera moves it. */
  cellAt(name, col, row, layout) {
    const view = this.terms[name];
    if (!view) return { x: 0, y: 0 };
    const frame = name === "phone" ? document.getElementById("phone") : document.getElementById("window");
    const box = name === "phone" ? layout.phone : layout.window;
    let x = 0;
    let y = 0;
    for (let node = view.host; node && node !== frame; node = node.offsetParent) {
      x += node.offsetLeft;
      y += node.offsetTop;
    }
    const cell = view.cell();
    return { x: box.x + box.s * (x + col * cell.width), y: box.y + box.s * (y + row * cell.height) };
  }

  /** The middle of a tab of the window. */
  tabAt(name, layout) {
    const tab = document.querySelector(`#tabs .tab[data-tab="${name}"]`);
    const x = tab.offsetLeft + Math.min(tab.offsetWidth / 2, 90);
    return { x: layout.window.x + layout.window.s * x, y: layout.window.y + layout.window.s * (tab.offsetTop + tab.offsetHeight / 2) };
  }

  layoutAt(time) {
    const win = document.getElementById("window");
    const phone = document.getElementById("phone");
    const centered = (STAGE.width - win.offsetWidth) / 2;
    const named = {
      desk: { wx: centered, wy: 34, ws: 1, wo: 1, px: STAGE.width + 40, py: 70, ps: 1, po: 0 },
      phone: { wx: 96, wy: 170, ws: 0.7, wo: 0.55, px: STAGE.width - phone.offsetWidth - 300, py: 26, ps: 0.94, po: 1 },
      away: { wx: centered, wy: 34, ws: 1, wo: 0, px: STAGE.width + 40, py: 70, ps: 1, po: 0 },
    };
    const cues = this.tracks.layout.map((cue) => ({ t: cue.t, seconds: cue.seconds, to: named[cue.name] }));
    const now = follow(cues, time, named.desk);
    return {
      window: { x: now.wx, y: now.wy, s: now.ws, o: now.wo },
      phone: { x: now.px, y: now.py, s: now.ps, o: now.po },
    };
  }

  cameraAt(time, layout) {
    const cues = this.tracks.camera.map((cue) => {
      if (!cue.area) return { t: cue.t, seconds: cue.seconds, to: { x: 0, y: 0, s: 1 } };
      const a = this.cellAt(cue.term, cue.area.col, cue.area.row, layout);
      const b = this.cellAt(cue.term, cue.area.col + cue.area.cols, cue.area.row + cue.area.rows, layout);
      const s = cue.scale ?? clamp(Math.min(1500 / (b.x - a.x), 700 / (b.y - a.y)), 1, 1.9);
      const middle = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
      return { t: cue.t, seconds: cue.seconds, to: { x: LOOK_AT.x - middle.x * s, y: LOOK_AT.y - middle.y * s, s } };
    });
    return follow(cues, time, { x: 0, y: 0, s: 1 });
  }

  pointerAt(time, layout) {
    const cues = this.tracks.pointer;
    const shown = latest(cues, time);
    if (!shown) return null;
    const moves = cues
      .filter((cue) => cue.term || cue.tab)
      .map((cue) => ({
        t: cue.t,
        seconds: cue.seconds,
        to: cue.tab ? this.tabAt(cue.tab, layout) : this.cellAt(cue.term, cue.col + 0.5, cue.row + 0.5, layout),
      }));
    if (moves.length === 0) return null;
    const at = follow(moves, time, moves[0].to);
    const hidden = cues.filter((cue) => cue.hide !== undefined).map((cue) => ({ t: cue.t, seconds: 0.3, to: { o: cue.hide ? 0 : 1 } }));
    const click = latest(this.tracks.click, time);
    const since = click ? time - click.t : 9;
    return { ...at, o: follow(hidden, time, { o: 1 }).o, ripple: since < 0.5 ? since / 0.5 : null, press: since < 0.14 };
  }

  text(scene, index) {
    return this.scenes.find((candidate) => candidate.id === scene)?.captions[index] ?? "";
  }

  /** A line that gives way to the next one: the old one goes, then the new one comes. */
  fading(cues, time, textOf) {
    const index = cues.findLastIndex((cue) => cue.t <= time);
    if (index < 0) return { text: "", o: 0, rise: 0 };
    const now = cues[index];
    const before = cues[index - 1];
    const since = time - now.t;
    const next = cues[index + 1];
    if (before && since < 0.16 && textOf(before)) return { text: textOf(before), o: 1 - since / 0.16, rise: 0, cue: before };
    const come = out((since - (before ? 0.16 : 0)) / 0.34);
    const go = next && textOf(next) !== textOf(now) ? 1 : 1;
    return { text: textOf(now), o: come * go, rise: (1 - come) * 14, cue: now };
  }

  windowAt(time) {
    const state = { title: "eixo", state: "idle", what: null, notice: null };
    for (const note of this.notes) {
      if (note.t > time) break;
      if (note.kind === "title" && note.text) state.title = note.text;
      else if (note.kind === "state") {
        state.state = note.fields.state;
        state.what = note.fields;
      } else if (note.kind === "notify") state.notice = note;
    }
    return state;
  }

  async seek(time) {
    const t = clamp(time, 0, this.duration);
    this.time = t;
    let changed = false;
    for (const view of Object.values(this.terms)) changed = (await view.seek(t)) || changed;
    const drawn = this.draw(t);
    const same = !changed && drawn === this.last;
    this.last = drawn;
    if (!same) await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
    return !same;
  }

  /** Sets everything that is not a terminal. Returns what it set, to tell whether a frame differs from the last. */
  draw(t) {
    const set = (element, style) => Object.assign(element.style, style);
    const said = [];
    const note = (...values) => said.push(values.map((value) => (typeof value === "number" ? value.toFixed(3) : value)).join(","));

    const layout = this.layoutAt(t);
    const win = document.getElementById("window");
    const phone = document.getElementById("phone");
    set(win, { transform: `translate(${layout.window.x}px, ${layout.window.y}px) scale(${layout.window.s})`, opacity: layout.window.o });
    set(phone, {
      transform: `translate(${layout.phone.x}px, ${layout.phone.y}px) scale(${layout.phone.s})`,
      opacity: layout.phone.o,
      visibility: layout.phone.o > 0.001 ? "visible" : "hidden",
    });
    note(layout.window.x, layout.window.y, layout.window.s, layout.window.o, layout.phone.x, layout.phone.o);

    const camera = this.cameraAt(t, layout);
    set(document.getElementById("camera"), { transform: `translate(${camera.x}px, ${camera.y}px) scale(${camera.s})` });
    note(camera.x, camera.y, camera.s);

    const pointer = this.pointerAt(t, layout);
    const arrow = document.getElementById("pointer");
    if (pointer) {
      set(arrow, {
        display: "block",
        opacity: pointer.o,
        transform: `translate(${pointer.x}px, ${pointer.y}px) scale(${(pointer.press ? 0.86 : 1) / camera.s})`,
      });
      const ripple = arrow.querySelector(".ripple");
      set(ripple, pointer.ripple === null
        ? { opacity: 0 }
        : { opacity: 0.9 * (1 - pointer.ripple), transform: `scale(${0.3 + 1.1 * out(pointer.ripple)})` });
      note(pointer.x, pointer.y, pointer.o, pointer.ripple ?? -1, pointer.press);
    } else set(arrow, { display: "none" });

    // The window takes the colors of eixo's theme when that changes.
    for (const frame of ["window", "phone"]) {
      const paper = Boolean(latest(this.tracks.chrome.filter((cue) => (cue.frame ?? "window") === frame), t)?.light);
      document.getElementById(frame).classList.toggle("light", paper);
      note(paper);
    }

    // The tabs of the window say what eixo told the terminal.
    const tab = latest(this.tracks.tab, t)?.name ?? "eixo";
    const about = this.windowAt(t);
    const side = latest(this.tracks.side, t);
    for (const element of document.querySelectorAll("#tabs .tab")) element.classList.toggle("active", element.dataset.tab === tab);
    const mine = document.querySelector('#tabs .tab[data-tab="eixo"]');
    mine.querySelector(".title").textContent = about.title;
    const working = about.state === "working" || about.state === "thinking";
    const blocked = about.state === "blocked";
    const light = mine.querySelector(".state");
    light.className = `state ${blocked ? "blocked" : working ? "working" : about.state === "done" ? "done" : "idle"}`;
    light.style.transform = working ? `rotate(${Math.round(t * 420) % 360}deg)` : "";
    const badge = mine.querySelector(".badge");
    badge.textContent = blocked ? `needs you · ${about.what?.kind ?? "request"}` : "";
    badge.classList.toggle("on", blocked);
    set(document.getElementById("pane-shell"), { display: tab === "shell" ? "block" : "none" });
    const sidePane = document.getElementById("pane-side");
    set(sidePane, { display: side?.open ? "block" : "none" });
    note(tab, about.title, about.state, working ? Math.round(t * 420) % 360 : 0, Boolean(side?.open));

    // What the desktop shows when the terminal is not looked at and asks for attention.
    const toast = document.getElementById("toast");
    const notice = about.notice;
    const age = notice ? t - notice.t : 99;
    if (notice && age < 4.2 && tab !== "eixo") {
      const come = out(age / 0.4);
      const go = clamp((age - 3.8) / 0.4);
      toast.querySelector(".title").textContent = notice.title;
      toast.querySelector(".body").textContent = notice.body;
      set(toast, { display: "block", opacity: come * (1 - go), transform: `translateX(${(1 - come) * 60}px)` });
      note("toast", notice.title, come, go);
    } else set(toast, { display: "none" });

    const caption = this.fading(this.tracks.caption, t, (cue) => this.text(cue.scene, cue.index));
    const line = document.querySelector("#caption .line");
    if (line.dataset.text !== caption.text) {
      line.dataset.text = caption.text;
      line.innerHTML = caption.text.replace(/\*(.+?)\*/gu, "<em>$1</em>");
    }
    set(line, { opacity: caption.o, transform: `translateY(${caption.rise}px)` });
    note(caption.text, caption.o);

    const tag = this.fading(this.tracks.tag, t, (cue) => cue.text ?? "");
    const pill = document.querySelector("#caption .tag");
    pill.querySelector(".text").textContent = tag.text;
    pill.querySelector(".mark").textContent = tag.cue?.own ? "eixo's own" : "native";
    pill.classList.toggle("own", Boolean(tag.cue?.own));
    set(pill, { opacity: tag.text ? tag.o : 0, transform: `translateY(${-tag.rise}px)` });
    note(tag.text, tag.o);

    const keys = latest(this.tracks.keys, t);
    const keysAge = keys ? t - keys.t : 99;
    const caps = document.getElementById("keys");
    if (keys && keysAge < 1.6) {
      if (caps.dataset.keys !== keys.keys.join("+")) {
        caps.dataset.keys = keys.keys.join("+");
        caps.replaceChildren(...keys.keys.map((key) => Object.assign(document.createElement("kbd"), { textContent: key })));
      }
      set(caps, { display: "flex", opacity: out(keysAge / 0.15) * (1 - clamp((keysAge - 1.3) / 0.3)) });
      note("keys", caps.dataset.keys, keysAge);
    } else set(caps, { display: "none" });

    this.scenes.forEach((scene, at) => {
      const done = clamp((t - scene.from) / scene.seconds);
      document.querySelector(`#progress i:nth-child(${at + 1}) b`).style.transform = `scaleX(${done})`;
    });
    note(Math.round(t * 30));

    const end = latest(this.tracks.end, t);
    const card = document.getElementById("end");
    if (end) {
      const come = ease((t - end.t) / 0.7);
      card.querySelector(".claim").textContent = this.board.end.claim;
      card.querySelector(".install").textContent = this.board.end.install;
      set(card, { display: "flex", opacity: come });
      set(card.querySelector(".word"), { transform: `scale(${mix(0.92, 1, out((t - end.t) / 1.6))})` });
      note("end", come);
    } else set(card, { display: "none" });

    return said.join("|");
  }
}

async function start() {
  window.phase = "loading the recording";
  const [cast, board] = await Promise.all([fetch("/cast.json").then((r) => r.json()), fetch("/board.json").then((r) => r.json())]);
  window.phase = "loading the fonts";
  await Promise.all([400, 700].map((weight) => document.fonts.load(`${weight} 22px ${FONT}`)));
  window.phase = "reading the recording";
  const player = new Player(cast, board);
  window.phase = "drawing the first frame";
  window.player = player;
  window.duration = player.duration;
  window.seek = (time) => player.seek(time);
  await player.seek(0);

  if (new URLSearchParams(location.search).has("preview")) preview(player);
  window.ready = true;
}

/** Plays in a browser, with a bar to move through it. */
function preview(player) {
  document.body.classList.add("preview");
  const fit = () => {
    const scale = Math.min(innerWidth / STAGE.width, (innerHeight - 44) / STAGE.height);
    player.stage.style.transform = `scale(${scale})`;
  };
  addEventListener("resize", fit);
  fit();
  const scrub = document.getElementById("scrub");
  const button = document.getElementById("play");
  const label = document.getElementById("time");
  scrub.max = String(player.duration);
  let playing = false;
  let busy = false;
  // The spoken lines, each started as the time passes its beginning.
  let heard = -1;
  const speak = (time) => {
    const due = player.voices.findLastIndex((line) => line.t <= time);
    if (playing && due > heard && time - player.voices[due].t < 0.5) new Audio(`/out/voice/${player.voices[due].file}`).play();
    heard = due;
  };
  const show = async (time) => {
    if (busy) return;
    busy = true;
    speak(time);
    await player.seek(time);
    scrub.value = String(time);
    const scene = player.scenes.find((candidate) => time < candidate.until) ?? player.scenes.at(-1);
    label.textContent = `${time.toFixed(1)} s · ${scene.id}`;
    busy = false;
  };
  scrub.addEventListener("input", () => show(Number(scrub.value)));
  button.addEventListener("click", () => {
    playing = !playing;
    button.textContent = playing ? "Pause" : "Play";
    let from = performance.now() - Number(scrub.value) * 1000;
    const tick = async () => {
      if (!playing) return;
      const time = (performance.now() - from) / 1000;
      if (time >= player.duration) {
        playing = false;
        button.textContent = "Play";
        return;
      }
      await show(time);
      requestAnimationFrame(tick);
    };
    tick();
  });
  show(Number(new URLSearchParams(location.search).get("t") ?? 0));
}

start().catch((error) => {
  window.failed = String(error?.stack ?? error);
  document.body.textContent = window.failed;
});
