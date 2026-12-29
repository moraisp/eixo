// Plays the recording in a browser, with a bar to move through it: `npm run preview`.
import { serve } from "./serve.mjs";

const { url } = await serve(Number(process.env.PORT ?? 4173));
console.log(`Open ${url}?preview — Ctrl+C ends it.`);
