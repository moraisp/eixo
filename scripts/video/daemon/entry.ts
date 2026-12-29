// The daemon of the video: eixo's own daemon, with the harnesses of `drivers.ts` in place of the real ones.
// The recording starts it before eixo, which then finds it on its socket. Nothing in `bridge/` or `vendor/` is
// changed for it: both differences are made as the files are loaded.
import * as NodeModule from "node:module";

const here = new URL(".", import.meta.url).href;
const story = new URL("../story/", import.meta.url).href;
const bridgeSrc = new URL("../../../bridge/src/", import.meta.url).href;
const drivers = new URL("./drivers.ts", import.meta.url).href;
/** The folder of the recording's own programs, such as its `sudo`. */
const STAND_INS = process.env.EIXO_VIDEO_BIN ?? "";

NodeModule.registerHooks({
  resolve(specifier, context, nextResolve) {
    // Our files have no packages of their own: they take those of the bridge.
    const ours = context.parentURL?.startsWith(here) || context.parentURL?.startsWith(story);
    if (ours && !/^(?:\.|\/|file:|node:)/u.test(specifier)) {
      return nextResolve(specifier, { ...context, parentURL: `${bridgeSrc}bridge.ts` });
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url.endsWith("/apps/server/src/provider/builtInDrivers.ts")) {
      return {
        format: "module",
        source: `export { BUILT_IN_DRIVERS } from ${JSON.stringify(drivers)};`,
        shortCircuit: true,
      };
    }
    const loaded = nextLoad(url, context);
    if (STAND_INS && url.endsWith("/bridge/src/secrets.ts")) {
      // The video's `sudo` is a stand-in that takes the password and runs nothing as root. Without this the
      // daemon would look for the system's own sudo, whatever PATH says, and try the typed password on it.
      const source = typeof loaded.source === "string" ? loaded.source : Buffer.from(loaded.source as Uint8Array).toString("utf8");
      const from = 'export const SYSTEM_PATH = "';
      if (!source.includes(from)) throw new Error("secrets.ts has no SYSTEM_PATH any more: the video would run the real sudo");
      return { ...loaded, source: source.replace(from, `${from}${STAND_INS}:`) };
    }
    return loaded;
  },
});

await import(`${bridgeSrc}daemon.ts`);
