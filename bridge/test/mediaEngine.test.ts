import assert from "node:assert/strict";
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeHttp from "node:http";
import type { AddressInfo } from "node:net";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import {
  SHOW_MEDIA_TOOL_DEFINITION,
  fitCells,
  inferMediaKind,
  isSafeMagickPath,
  prepareNativeMedia,
  pruneNativeMediaTempDir,
  renderMermaidStyled,
  renderMermaidUnicode,
} from "../src/mediaEngine.ts";

test("SHOW_MEDIA_TOOL_DEFINITION covers native capabilities", () => {
  assert.equal(SHOW_MEDIA_TOOL_DEFINITION.name, "show_media");
  assert.ok(SHOW_MEDIA_TOOL_DEFINITION.description.includes("video"));
  assert.ok(SHOW_MEDIA_TOOL_DEFINITION.description.includes("audio"));
  assert.ok(SHOW_MEDIA_TOOL_DEFINITION.description.includes("pdf"));
  assert.ok(SHOW_MEDIA_TOOL_DEFINITION.description.includes("mermaid"));
});

test("inferMediaKind auto-detects from extensions, compare pairs, and inline content", () => {
  assert.equal(inferMediaKind({ path: "/tmp/a.png" }), "image");
  assert.equal(inferMediaKind({ path: "/tmp/clip.mp4" }), "video");
  assert.equal(inferMediaKind({ path: "/tmp/sound.wav" }), "audio");
  assert.equal(inferMediaKind({ path: "/tmp/doc.pdf" }), "pdf");
  assert.equal(inferMediaKind({ path: "/tmp/graph.mmd" }), "mermaid");
  assert.equal(inferMediaKind({ path: "/tmp/page.html" }), "html");
  assert.equal(inferMediaKind({ before: "/tmp/a.png", after: "/tmp/b.png" }), "compare");
  assert.equal(inferMediaKind({ content: "flowchart LR\n A --> B" }), "mermaid");
  assert.equal(inferMediaKind({ content: "<html><body>hi</body></html>" }), "html");
});

test("fitCells respects aspect ratios and bounds", () => {
  const wide = fitCells(1920, 1080, "medium");
  assert.ok(wide.cols >= 16 && wide.cols <= 68);
  assert.ok(wide.rows >= 4 && wide.rows <= 16);
  const tall = fitCells(600, 1200, "large");
  assert.ok(tall.rows <= 22);
});

test("prepareNativeMedia renders Mermaid Unicode box art and persists native slot JSON", async () => {
  const tmpRoot = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_media_test_"));
  try {
    const art = await renderMermaidUnicode("flowchart LR\n  A[Start] --> B[End]");
    assert.ok(art && art.length >= 3);
    assert.ok(art.join("\n").includes("Start"));
    assert.ok(art.join("\n").includes("End"));

    const styled = await renderMermaidStyled(
      "flowchart LR\n  A[Start]:::hot --> B[End]\n  classDef hot fill:#1e3a5f,stroke:#58a6ff,font-weight:bold",
    );
    assert.ok(styled && styled.styled.length >= 3);
    assert.equal(styled.kind, "flowchart");
    assert.ok(
      styled.styled.some((row) =>
        row.some((s) => s.fill === "#1e3a5f" && s.stroke === "#58a6ff" && s.bold === true),
      ),
    );

    const res = await prepareNativeMedia(
      {
        kind: "mermaid",
        content: "flowchart LR\n  A[Bridge] --> B[Kitty]",
        title: "Pipeline",
      },
      tmpRoot,
    );
    assert.equal(res.slot.kind, "mermaid");
    assert.ok(res.slot.text_lines && res.slot.text_lines.length >= 3);
    assert.ok(res.slot.styled_lines && res.slot.styled_lines.length >= 3);
    assert.equal(res.slot.diagram_kind, "flowchart");
    assert.ok(res.markdown.includes(`⟦media:${res.slot.slot_id}⟧`));
    assert.equal(res.markdown.split("\n").filter((l) => l.startsWith("⟦media:")).length, 1);
    const slotFile = NodePath.join(tmpRoot, "slots", `${res.slot.slot_id}.json`);
    assert.ok(NodeFS.existsSync(slotFile));
  } finally {
    NodeFS.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("prepareNativeMedia handles image and compare end-to-end", async () => {
  const tmpRoot = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_media_e2e_"));
  try {
    // Use bundled harness icon PNGs in assets/ for zero-external-file image & compare test.
    const iconA = NodePath.resolve(import.meta.dirname, "../../assets/harness-icons/antigravity.png");
    const iconB = NodePath.resolve(import.meta.dirname, "../../assets/harness-icons/codex-dark.png");
    if (NodeFS.existsSync(iconA) && NodeFS.existsSync(iconB)) {
      const imgRes = await prepareNativeMedia({ path: iconA, title: "Icon" }, tmpRoot);
      assert.equal(imgRes.slot.kind, "image");
      assert.equal(imgRes.slot.source, iconA);
      assert.ok(imgRes.markdown.includes(`⟦media:${imgRes.slot.slot_id}⟧`));
      assert.equal(imgRes.markdown.split("\n").filter((l) => l.startsWith("⟦media:")).length, 1);

      const cmpRes = await prepareNativeMedia({ before: iconA, after: iconB, title: "Compare Icons" }, tmpRoot);
      assert.equal(cmpRes.slot.kind, "compare");
      assert.equal(cmpRes.slot.source, iconB);
      assert.equal(cmpRes.slot.before, iconA);
      assert.equal(cmpRes.slot.views?.length, 3);
      assert.ok(cmpRes.markdown.includes(`⟦media:${cmpRes.slot.slot_id}⟧`));
      assert.equal(cmpRes.markdown.split("\n").filter((l) => l.startsWith("⟦media:")).length, 1);
    }
  } finally {
    NodeFS.rmSync(tmpRoot, { recursive: true, force: true });
  }
});

test("a PDF render that dies halfway is retried, not served as complete", async () => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_pdf_"));
  const oldPath = process.env.PATH;
  try {
    const bin = NodePath.join(tmp, "bin");
    const icon = NodePath.resolve(import.meta.dirname, "../../assets/harness-icons/antigravity.png");
    NodeFS.mkdirSync(bin);
    // First run writes one page and fails; later runs write three.
    NodeFS.writeFileSync(
      NodePath.join(bin, "pdftoppm"),
      `#!/bin/sh
for out; do :; done
cp "${icon}" "$out-1.png"
[ -e "${tmp}/ran" ] || { touch "${tmp}/ran"; exit 1; }
cp "${icon}" "$out-2.png"; cp "${icon}" "$out-3.png"
`,
      { mode: 0o755 },
    );
    process.env.PATH = `${bin}:${oldPath}`;
    const pdf = NodePath.join(tmp, "doc.pdf");
    NodeFS.writeFileSync(pdf, "%PDF-1.4");
    const root = NodePath.join(tmp, "media");
    await assert.rejects(() => prepareNativeMedia({ path: pdf }, root));
    const ok = await prepareNativeMedia({ path: pdf }, root);
    assert.equal(ok.slot.pages?.length, 3);
    assert.equal(NodeFS.readdirSync(NodePath.join(root, "pdf")).length, 1, "no scratch dirs left behind");

    // A cache directory containing only stray non-page files must be re-rendered rather than crashing.
    const pdfCacheSub = NodePath.join(root, "pdf", NodeFS.readdirSync(NodePath.join(root, "pdf"))[0]!);
    for (const f of NodeFS.readdirSync(pdfCacheSub)) NodeFS.rmSync(NodePath.join(pdfCacheSub, f));
    NodeFS.writeFileSync(NodePath.join(pdfCacheSub, ".DS_Store"), "junk");
    const recovered = await prepareNativeMedia({ path: pdf }, root);
    assert.equal(recovered.slot.pages?.length, 3);
  } finally {
    process.env.PATH = oldPath;
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  }
});

test("media prune evicts old renders one by one and keeps the recent ones beside them", () => {
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-media-prune-"));
  try {
    const now = Date.now();
    const age = (p: string, hours: number) => {
      const d = new Date(now - hours * 3600 * 1000);
      NodeFS.utimesSync(p, d, d);
    };
    const paths = ["old", "mid", "fresh"].map((name, i) => {
      const dir = NodePath.join(root, "frames", name);
      NodeFS.mkdirSync(dir, { recursive: true });
      const frame = NodePath.join(dir, "frame_0001.png");
      NodeFS.writeFileSync(frame, Buffer.alloc(4096, i));
      const hours = [48, 2, 1][i]!;
      age(frame, hours);
      age(dir, hours);
      return dir;
    });
    age(NodePath.join(root, "frames"), 1);
    pruneNativeMediaTempDir(root, { maxAgeMs: 24 * 3600 * 1000, maxBytes: 5000, nowMs: now });
    assert.deepEqual(paths.map((p) => NodeFS.existsSync(p)), [false, false, true]);
  } finally {
    NodeFS.rmSync(root, { recursive: true, force: true });
  }
});

test("SHOW_MEDIA_TOOL_DEFINITION schema stays compact (< 1500 bytes)", () => {
  const bytes = Buffer.byteLength(JSON.stringify(SHOW_MEDIA_TOOL_DEFINITION), "utf8");
  assert.ok(bytes < 1500, `expected compact show_media schema < 1500B, got ${bytes}B`);
});

test("pruneNativeMediaTempDir enforces maxAgeMs, maxBytes, and protects recent files", () => {
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-media-prune-"));
  try {
    const now = Date.now();
    const oldFile = NodePath.join(root, "old.png");
    const midFile = NodePath.join(root, "mid.png");
    const freshFile = NodePath.join(root, "fresh.png");
    NodeFS.writeFileSync(oldFile, Buffer.alloc(1024, 1));
    NodeFS.writeFileSync(midFile, Buffer.alloc(4096, 2));
    NodeFS.writeFileSync(freshFile, Buffer.alloc(4096, 3));
    const oldDate = new Date(now - 48 * 3600 * 1000);
    const midDate = new Date(now - 2 * 3600 * 1000);
    NodeFS.utimesSync(oldFile, oldDate, oldDate);
    NodeFS.utimesSync(midFile, midDate, midDate);

    const res = pruneNativeMediaTempDir(root, {
      maxAgeMs: 24 * 3600 * 1000,
      maxBytes: 5000,
      protectRecentMs: 5 * 60 * 1000,
      nowMs: now,
    });
    assert.equal(NodeFS.existsSync(oldFile), false, "expired file should be removed");
    assert.equal(NodeFS.existsSync(midFile), false, "oldest over-budget file should be evicted");
    assert.equal(NodeFS.existsSync(freshFile), true, "recent file must be protected");
    assert.equal(res.removedEntries, 2);
  } finally {
    NodeFS.rmSync(root, { recursive: true, force: true });
  }
});

test("a file URL finds a file with a space or a percent sign in its name", async () => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-media-url-"));
  try {
    const file = NodePath.join(dir, "flow 100%.mmd");
    NodeFS.writeFileSync(file, "graph TD\nA-->B\n");
    for (const path of [pathToFileURL(file).href, `file://${file}`]) {
      const { slot } = await prepareNativeMedia({ path, kind: "mermaid" }, NodePath.join(dir, "out"));
      assert.equal(slot.source, file);
    }
  } finally {
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
});

const chromium = ["chromium", "google-chrome", "chromium-browser"].some(
  (bin) => NodeChildProcess.spawnSync(bin, ["--version"], { stdio: "ignore" }).status === 0,
);

test("an HTML page reaches no server unless it may use the network", { skip: !chromium && "no Chromium" }, async (t) => {
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-html-"));
  const hits: string[] = [];
  const server = NodeHttp.createServer((req, res) => {
    hits.push(req.url ?? "");
    res.end();
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.close();
    NodeFS.rmSync(root, { recursive: true, force: true });
  });
  const { port } = server.address() as AddressInfo;
  const content = ["127.0.0.1", "localhost"]
    .map((host) => `<img src="http://${host}:${port}/img"><script>fetch("http://${host}:${port}/fetch").catch(() => {})</script>`)
    .join("");
  const offline = await prepareNativeMedia({ kind: "html", content }, root);
  assert.deepEqual(hits, []);
  assert.match(offline.summary, /no network/);
  await prepareNativeMedia({ kind: "html", content, network: true }, root);
  assert.ok(hits.length > 0);
});

test("a media folder that is a link, or someone else's, is refused", async (t) => {
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-media-link-"));
  t.after(() => NodeFS.rmSync(root, { recursive: true, force: true }));
  NodeFS.mkdirSync(NodePath.join(root, "theirs"));
  NodeFS.symlinkSync("theirs", NodePath.join(root, "link"));
  const mermaid = { kind: "mermaid", content: "graph TD; A-->B" };
  await assert.rejects(prepareNativeMedia(mermaid, NodePath.join(root, "link")), /belongs to someone else/);
  if (process.getuid?.() !== 0) await assert.rejects(prepareNativeMedia(mermaid, "/usr"), /belongs to someone else/);

  // pruneNativeMediaTempDir must also refuse a symlinked root and never follow symlinked subdirs.
  const victim = NodePath.join(root, "theirs", "precious.png");
  NodeFS.writeFileSync(victim, "keep");
  const old = new Date(Date.now() - 48 * 3600 * 1000);
  NodeFS.utimesSync(victim, old, old);
  assert.throws(() => pruneNativeMediaTempDir(NodePath.join(root, "link")), /belongs to someone else/);
  assert.equal(NodeFS.existsSync(victim), true);

  const safeRoot = NodePath.join(root, "safe");
  NodeFS.mkdirSync(safeRoot, { mode: 0o700 });
  NodeFS.symlinkSync(NodePath.join(root, "theirs"), NodePath.join(safeRoot, "frames"));
  pruneNativeMediaTempDir(safeRoot, { maxAgeMs: 0, maxBytes: 0, protectRecentMs: 0 });
  assert.equal(NodeFS.existsSync(victim), true, "symlinked subdir target must never be pruned");
});

test("isSafeMagickPath rejects ImageMagick special characters and skips magick for unsafe paths", () => {
  assert.equal(isSafeMagickPath("/tmp/normal-photo_1.png"), true);
  for (const bad of ["label:foo", "/tmp/a:b.png", "/tmp/a[0].png", "/tmp/a]b.png", "-resize", "@list.txt", ""]) {
    assert.equal(isSafeMagickPath(bad), false, bad);
  }
});

test("prepareCompare and prepareAudio throw clearly if ffmpeg produces no output file", async (t) => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_media_fail_"));
  const oldPath = process.env.PATH;
  t.after(() => {
    process.env.PATH = oldPath;
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  });
  const bin = NodePath.join(tmp, "bin");
  NodeFS.mkdirSync(bin);
  // Fake ffmpeg exits 0 without writing any output file, forcing renderCachedFile -> false.
  NodeFS.writeFileSync(NodePath.join(bin, "ffmpeg"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  NodeFS.writeFileSync(NodePath.join(bin, "ffprobe"), "#!/bin/sh\necho '{}'\n", { mode: 0o755 });
  process.env.PATH = `${bin}:${oldPath}`;

  const icon = NodePath.resolve(import.meta.dirname, "../../assets/harness-icons/antigravity.png");
  const root = NodePath.join(tmp, "media");
  await assert.rejects(
    prepareNativeMedia({ before: icon, after: icon }, root),
    /Failed to render compare image/,
  );
  const wav = NodePath.join(tmp, "sound.wav");
  NodeFS.writeFileSync(wav, "RIFF");
  await assert.rejects(
    prepareNativeMedia({ path: wav }, root),
    /Failed to render audio waveform/,
  );
});

test("prepareHtml runs Chromium with ephemeral 0o700 --user-data-dir and hardening flags, and writes 0o600 files", async (t) => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_html_flags_"));
  const oldPath = process.env.PATH;
  t.after(() => {
    process.env.PATH = oldPath;
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  });
  const bin = NodePath.join(tmp, "bin");
  NodeFS.mkdirSync(bin);
  const argsFile = NodePath.join(tmp, "chrome-args.txt");
  const icon = NodePath.resolve(import.meta.dirname, "../../assets/harness-icons/antigravity.png");
  NodeFS.writeFileSync(
    NodePath.join(bin, "chromium"),
    `#!/bin/sh
printf '%s\n' "$@" > "${argsFile}"
for a; do
  case "$a" in
    --screenshot=*) cp "${icon}" "\${a#--screenshot=}" ;;
  esac
done
`,
    { mode: 0o755 },
  );
  process.env.PATH = `${bin}:${oldPath}`;

  const root = NodePath.join(tmp, "media");
  const res = await prepareNativeMedia({ kind: "html", content: "<html><body>ok</body></html>" }, root);
  const args = NodeFS.readFileSync(argsFile, "utf8").trim().split("\n");
  const userDataArg = args.find((a) => a.startsWith("--user-data-dir="));
  assert.ok(userDataArg, "must pass --user-data-dir");
  assert.ok(args.includes("--disable-extensions"));
  assert.ok(args.includes("--no-first-run"));
  assert.ok(args.includes("--disable-background-networking"));
  assert.ok(args.includes("--disable-component-update"));
  // Ephemeral profile dir must be cleaned up after capture.
  const profileDir = userDataArg.slice("--user-data-dir=".length);
  assert.equal(NodeFS.existsSync(profileDir), false, "ephemeral Chromium profile must be removed");
  // HTML source and PNG snapshot must be 0o600.
  assert.equal(NodeFS.statSync(res.slot.source!).mode & 0o777, 0o600);
  assert.equal(NodeFS.statSync(res.slot.png!).mode & 0o777, 0o600);
});
