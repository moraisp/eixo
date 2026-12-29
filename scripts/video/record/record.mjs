// Records the video: plays the scenes of the storyboard in terminals that nobody sees, with eixo's own daemon and
// harnesses that answer from a script, and keeps what was printed and done in `out/cast.json`. The lines of the
// narration are spoken first, as a scene waits for each of them.
//
//   node record/record.mjs [--until <scene>] [--show] [--fast] [--silent]
//
// `--until` stops after a scene, to try the first ones. `--show` prints the screen at the end of each scene.
// `--fast` does not wait for the lines to be said: for trying, not for the video. `--silent` speaks nothing.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { parseArgs } from "node:util";

import { CAST, OUT } from "../compose/serve.mjs";
import { PROGRAMS } from "../story/project.mjs";
import { ENV, SCENES, VOICE, prepare } from "../story/storyboard.mjs";
import { speak } from "../voice/voice.mjs";
import * as sandbox from "./sandbox.mjs";
import { Stage } from "./stage.mjs";

const { values: options } = parseArgs({
  options: { until: { type: "string" }, show: { type: "boolean" }, fast: { type: "boolean" }, silent: { type: "boolean" } },
});

if (!NodeFS.existsSync(sandbox.EIXO)) {
  console.error(`No ${sandbox.EIXO}: run \`cargo build --release\` first.`);
  process.exit(1);
}

const texts = SCENES.flatMap((scene) => (scene.lines ?? []).map(([, voice]) => voice)).filter(Boolean);
const voices = speak(texts, VOICE, { silent: options.silent || options.fast });
const stage = new Stage({ voices, fast: options.fast });
const context = { stage, sandbox, eixo: sandbox.EIXO };
let failed = false;
try {
  sandbox.reset();
  for (const [name, script] of Object.entries(PROGRAMS)) sandbox.program(name, script);
  await sandbox.startDaemon(ENV);
  await prepare(context);
  for (const scene of SCENES) {
    const taken = await stage.play(scene, context);
    console.log(`${scene.id.padEnd(14)} ${taken.toFixed(1).padStart(5)} s`);
    if (options.show) {
      for (const term of Object.values(stage.terms)) {
        if (term.exited !== null) continue;
        console.log(`--- ${term.name}\n${(await term.lines()).map((line) => line.trimEnd()).join("\n")}`);
      }
    }
    if (scene.id === options.until) break;
  }
} catch (error) {
  failed = true;
  console.error(String(error?.stack ?? error).slice(0, 6000));
  const log = sandbox.daemonLog().split("\n").slice(-25).join("\n");
  console.error(`--- the daemon said\n${log}`);
} finally {
  for (const term of Object.values(stage.terms)) await term.close();
  sandbox.stopDaemon();
}

NodeFS.mkdirSync(OUT, { recursive: true });
NodeFS.writeFileSync(CAST, JSON.stringify(stage.cast()));
const length = stage.scenes.length > 0 ? stage.scenes.at(-1).end - stage.scenes[0].start : 0;
console.log(`${NodePath.relative(process.cwd(), CAST)}: ${stage.scenes.length} scenes, ${length.toFixed(1)} s, ${(NodeFS.statSync(CAST).size / 1e6).toFixed(1)} MB`);
process.exit(failed ? 1 : 0);
