// The narration: each line of the storyboard is spoken once and kept, with its length, in `out/voice/`.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { fileURLToPath } from "node:url";

const HERE = fileURLToPath(new URL(".", import.meta.url));
export const FOLDER = NodePath.join(HERE, "..", "out", "voice");
const KNOWN = NodePath.join(FOLDER, "lines.json");

/** The name of the file of a line: it changes with the text, the voice and the speed. */
const idOf = (text, voice) => createHash("sha256").update(JSON.stringify([text, voice])).digest("hex").slice(0, 16);

/** How long a line would take if nobody can speak it here: about 15 letters a second. */
const guessed = (text) => 0.4 + text.length / 15;

/**
 * Speaks the lines that are not there yet. Returns for each text its file and its length in seconds; without
 * `uv`, or with `silent`, there is no file and the length is a guess, so the video is paced the same.
 * @param {string[]} texts
 * @param {{ name: string, speed: number, say: Record<string, string> }} voice
 */
export function speak(texts, voice, { silent = false } = {}) {
  NodeFS.mkdirSync(FOLDER, { recursive: true });
  const known = NodeFS.existsSync(KNOWN) ? JSON.parse(NodeFS.readFileSync(KNOWN, "utf8")) : {};
  const lines = texts.map((text) => ({ text, id: idOf(text, voice) }));
  const missing = lines.filter(({ id }) => !known[id] || !NodeFS.existsSync(NodePath.join(FOLDER, `${id}.wav`)));
  if (missing.length > 0 && !silent) {
    const script = NodePath.join(FOLDER, "to-speak.json");
    NodeFS.writeFileSync(
      script,
      JSON.stringify({ say: voice.say, lines: missing.map(({ id, text }) => ({ id, text, voice: voice.name, speed: voice.speed })) }),
    );
    const spoken = spawnSync("uv", ["run", "--quiet", NodePath.join(HERE, "speak.py"), script, FOLDER], { encoding: "utf8" });
    NodeFS.rmSync(script, { force: true });
    if (spoken.status === 0) {
      for (const row of spoken.stdout.trim().split("\n")) {
        const [id, seconds] = row.split("\t");
        if (id && seconds) known[id] = Number(seconds);
      }
      NodeFS.writeFileSync(KNOWN, JSON.stringify(known, null, 2));
    } else {
      console.error(`No voice: ${spoken.error?.message ?? spoken.stderr?.trim().split("\n").at(-1)}\nThe video is paced as if the lines were spoken, and has no sound.`);
    }
  }
  return new Map(
    lines.map(({ text, id }) => {
      const file = NodePath.join(FOLDER, `${id}.wav`);
      const there = known[id] !== undefined && NodeFS.existsSync(file);
      return [text, { file: there ? file : null, seconds: there ? known[id] : guessed(text) }];
    }),
  );
}
