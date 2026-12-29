// Serves the page of the video with the recording and the texts of the storyboard.
import * as NodeFS from "node:fs";
import * as NodeHttp from "node:http";
import * as NodePath from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("..", import.meta.url));
export const OUT = NodePath.join(ROOT, "out");
export const CAST = NodePath.join(OUT, "cast.json");

const TYPES = { ".wav": "audio/wav", ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".json": "application/json", ".map": "application/json" };

/** What the page needs of the storyboard: the texts and times, not what the scenes do. */
async function board() {
  // Read anew each time, so a changed caption shows without a new recording.
  const story = await import(`../story/storyboard.mjs?${Date.now()}`);
  const recorded = new Set(JSON.parse(NodeFS.readFileSync(CAST, "utf8")).scenes.map((scene) => scene.id));
  return {
    fonts: story.FONTS,
    end: story.END,
    scenes: story.SCENES.filter((scene) => recorded.has(scene.id)).map(({ id, lines }) => ({
      id,
      captions: (lines ?? []).map(([caption]) => caption),
    })),
  };
}

export function serve(port = 0) {
  const server = NodeHttp.createServer(async (request, response) => {
    try {
      const path = decodeURIComponent(new URL(request.url, "http://localhost").pathname);
      if (path === "/board.json") {
        response.writeHead(200, { "Content-Type": TYPES[".json"], "Cache-Control": "no-store" });
        response.end(JSON.stringify(await board()));
        return;
      }
      const file =
        path === "/"
          ? NodePath.join(ROOT, "compose/index.html")
          : path === "/cast.json"
            ? CAST
            : path.startsWith("/node_modules/") || path.startsWith("/out/voice/")
              ? NodePath.join(ROOT, path)
              : NodePath.join(ROOT, "compose", path);
      if (!file.startsWith(ROOT) || !NodeFS.existsSync(file)) {
        response.writeHead(404).end("not found");
        return;
      }
      response.writeHead(200, { "Content-Type": TYPES[NodePath.extname(file)] ?? "application/octet-stream", "Cache-Control": "no-store" });
      NodeFS.createReadStream(file).pipe(response);
    } catch (error) {
      response.writeHead(500).end(String(error?.stack ?? error));
    }
  });
  return new Promise((resolve) => server.listen(port, "127.0.0.1", () => resolve({ server, url: `http://127.0.0.1:${server.address().port}/` })));
}
