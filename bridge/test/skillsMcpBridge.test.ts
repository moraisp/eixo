import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeHTTP from "node:http";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import * as Effect from "effect/Effect";

import {
  LazyMcpClient,
  MAX_PROXY_SCHEMA_BYTES,
  type McpServerRecord,
  budgetToolSearchResults,
  compactAdvertisedJsonSchema,
  listMergedSkills,
  mergeMcpServers,
  readCachedMcpTools,
  resolveDisabledSkillSets,
  resolveDisabledSkills,
  resolveSkillInvocationPrompt,
  saveTuiMcpOverride,
  toggleTuiDisabledSkill,
  truncateMcpToolCallResult,
  writeCachedMcpTools,
} from "../src/skillsMcpBridge.ts";
import { makeMcpToolExposure } from "../src/bridge.ts";

test("listMergedSkills merges provider skills with skill folders, reading only the frontmatter", () => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_skill_test_"));
  try {
    const dir = NodePath.join(tmp, "alpha");
    NodeFS.mkdirSync(dir, { recursive: true });
    // Write a file much larger than 1 KB so only frontmatter chunk matters.
    NodeFS.writeFileSync(
      NodePath.join(dir, "SKILL.md"),
      `---\nname: alpha\ndescription: Alpha skill\n---\n${"x".repeat(4096)}`,
    );
    for (const [name, body] of [
      ["folded", "---\nname: folded\ndescription: >\n  Folded text\n  over two lines.\n---\n"],
      ["plain", "# Plain markdown\nname: not-a-skill\ndescription: should be ignored\n"],
    ] as const) {
      NodeFS.mkdirSync(NodePath.join(tmp, name));
      NodeFS.writeFileSync(NodePath.join(tmp, name, "SKILL.md"), body);
    }
    const merged = listMergedSkills(
      tmp,
      [{ name: "provider-one", description: "From provider" }],
      [{ dir: tmp, source: "test" }],
    );
    assert.ok(merged.some((s) => s.name === "provider-one" && s.source === "provider"));
    assert.ok(merged.some((s) => s.name === "alpha" && s.description === "Alpha skill"));
    assert.ok(merged.some((s) => s.name === "folded" && s.description === "Folded text over two lines."));
    assert.ok(merged.some((s) => s.name === "plain" && s.description === ""), "body keys are not frontmatter");
  } finally {
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  }
});

test("mergeMcpServers merges agent servers without injecting external show-your-work plugin", () => {
  const tmpCfg = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_mcp_test_"));
  try {
    const overrides = new Map<string, { enabled?: boolean; deferred?: boolean }>([
      ["custom", { enabled: false, deferred: false }],
    ]);
    const list = mergeMcpServers({
      configDir: tmpCfg,
      agentServers: [
        {
          name: "custom",
          transport: { type: "stdio", command: "echo", args: ["hi"] },
          sources: [{ agent: "Codex" }],
        },
      ],
      sessionOverrides: overrides,
    });
    const custom = list.find((s) => s.name === "custom");
    assert.ok(custom);
    assert.equal(custom.enabled, false);
    assert.equal(custom.deferred, false);
    assert.ok(!list.some((s) => s.sources.includes("auto:show-your-work")));
  } finally {
    NodeFS.rmSync(tmpCfg, { recursive: true, force: true });
  }
});

test("mergeMcpServers offers the server of a project only in that project", () => {
  const configDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_mcp_project_"));
  try {
    const home = NodeOS.homedir();
    const server = (name: string, command: string, ...projects: Array<string | undefined>) => ({
      name,
      transport: { type: "stdio" as const, command, args: [] },
      sources: projects.map((project) => ({ agent: "Claude", driver: "claudeAgent", ...(project ? { project } : {}) })),
    });
    const agentServers = [
      server("everywhere", "u", undefined, "~/a"),
      server("same", "of-a", "~/a"),
      server("same", "of-b", "~/b"),
      server("only-b", "b", "~/b"),
      server("absolute", "x", "/srv/x"),
    ];
    const offered = (cwd?: string) =>
      mergeMcpServers({ configDir, agentServers, sessionOverrides: new Map(), ...(cwd ? { cwd } : {}) }).map(
        ({ name, transport }) => `${name}:${transport.type === "stdio" ? transport.command : ""}`,
      );
    assert.deepEqual(offered(NodePath.join(home, "a")), ["everywhere:u", "same:of-a"]);
    assert.deepEqual(offered(NodePath.join(home, "b/deep")), ["everywhere:u", "only-b:b", "same:of-b"]);
    assert.deepEqual(offered(NodePath.join(home, "ab")), ["everywhere:u"]);
    assert.deepEqual(offered("/srv/x"), ["absolute:x", "everywhere:u"]);
    assert.equal(offered().length, 4);
  } finally {
    NodeFS.rmSync(configDir, { recursive: true, force: true });
  }
});

test("McpToolExposure enforces 8KB schema cap in deferred-proxy mode", async () => {
  const bigSchema = { type: "object", properties: { pad: { type: "string", description: "x".repeat(5000) } } };
  const exposure = makeMcpToolExposure(
    () => [
      { name: "tool_a", description: "Alpha big schema", inputSchema: bigSchema },
      { name: "tool_b", description: "Beta big schema", inputSchema: bigSchema },
      { name: "tool_c", description: "Gamma big schema", inputSchema: bigSchema },
    ],
    () => Effect.void,
  );
  const res = await Effect.runPromise(exposure.search("s1", "schema", { mode: "deferred-proxy" }));
  assert.ok(res.length >= 1);
  assert.ok(Buffer.byteLength(JSON.stringify({ tools: res }), "utf8") <= 8_000);
});

test("LazyMcpClient handles ENOENT cleanly and coalesces concurrent starts", async () => {
  const missing = new LazyMcpClient({
    name: "missing",
    transport: { type: "stdio", command: "/__nonexistent_eixo_mcp__", args: [] },
    sources: ["test"],
    enabled: true,
    deferred: true,
  });
  await assert.rejects(() => missing.listTools(), /ENOENT|failed|exited/i);
  missing.dispose();

  // Minimal fake stdio MCP server to verify concurrent listTools coalesces into 1 spawn.
  const tmpDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_lazymcp_"));
  const pidLog = NodePath.join(tmpDir, "pids.log");
  const script = NodePath.join(tmpDir, "fake_mcp.mjs");
  NodeFS.writeFileSync(
    script,
    `import fs from "node:fs";
import readline from "node:readline";
fs.appendFileSync(${JSON.stringify(pidLog)}, process.pid + "\\n");
const rl = readline.createInterface({ input: process.stdin });
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.method === "initialize") {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: "2024-11-05", capabilities: {}, serverInfo: { name: "fake", version: "1" } } }) + "\\n");
  } else if (msg.method === "tools/list") {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { tools: [{ name: "ping", description: "Ping", inputSchema: { type: "object" } }] } }) + "\\n");
  } else if (msg.method === "tools/call") {
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { content: [{ type: "text", text: "pong:" + JSON.stringify(msg.params.arguments) }] } }) + "\\n");
  }
});
`,
  );
  const client = new LazyMcpClient({
    name: "fake",
    transport: { type: "stdio", command: process.execPath, args: [script] },
    sources: ["test"],
    enabled: true,
    deferred: true,
  });
  try {
    const [a, b] = await Promise.all([client.listTools(), client.listTools()]);
    assert.equal(a[0]?.name, "fake.ping");
    assert.equal(b[0]?.name, "fake.ping");
    const pids = NodeFS.readFileSync(pidLog, "utf8").trim().split("\n").filter(Boolean);
    assert.equal(pids.length, 1, "concurrent listTools must spawn only one child");
    const res = (await client.callTool("fake.ping", { ok: true })) as { content: Array<{ text: string }> };
    assert.equal(res.content[0]?.text, 'pong:{"ok":true}');
  } finally {
    client.dispose();
    NodeFS.rmSync(tmpDir, { recursive: true, force: true });
  }
});

function stdioServer(script: string, name = "fake", args: ReadonlyArray<string> = []) {
  return {
    name,
    transport: { type: "stdio" as const, command: process.execPath, args: [script, ...args] },
    sources: ["test"],
    enabled: true,
    deferred: true,
  };
}

function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

test("LazyMcpClient survives a server that exits immediately", async () => {
  // Writing to the dead child's stdin raises EPIPE; unhandled, that would kill the shared daemon.
  for (const command of ["false", "true"]) {
    const client = new LazyMcpClient({ ...stdioServer(""), transport: { type: "stdio", command, args: [] } });
    await assert.rejects(() => client.listTools(), /exited|failed|EPIPE/iu);
    client.dispose();
  }
  await new Promise((r) => setTimeout(r, 50));
});

test("LazyMcpClient kills a server that never finishes starting, and a retry starts clean", async () => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_slowmcp_"));
  const pidLog = NodePath.join(tmp, "pids.log");
  const script = NodePath.join(tmp, "slow.mjs");
  // First start hangs; later starts answer. Also sends a server request whose id collides with ours.
  NodeFS.writeFileSync(
    script,
    `import fs from "node:fs";
import readline from "node:readline";
const log = ${JSON.stringify(pidLog)};
const first = !fs.existsSync(log);
fs.appendFileSync(log, process.pid + "\\n");
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\\n");
readline.createInterface({ input: process.stdin }).on("line", (line) => {
  const msg = JSON.parse(line);
  if (first || msg.id === undefined) return;
  send({ id: msg.id, method: "roots/list" });
  if (msg.method === "initialize") send({ id: msg.id, result: {} });
  if (msg.method === "tools/list") send({ id: msg.id, result: { tools: [{ name: "ping" }] } });
});
setInterval(() => {}, 1000);
`,
  );
  const client = new LazyMcpClient(stdioServer(script), { startTimeoutMs: 400 });
  try {
    await assert.rejects(() => client.listTools(), /timed out/u);
    const tools = await client.listTools();
    assert.equal(tools[0]?.name, "fake.ping");
    client.dispose();
    const pids = NodeFS.readFileSync(pidLog, "utf8").trim().split("\n").map(Number);
    assert.equal(pids.length, 2);
    const deadline = Date.now() + 3_000;
    while (pids.some(isAlive) && Date.now() < deadline) await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(pids.filter(isAlive), [], "no MCP child may outlive its client");
  } finally {
    client.dispose();
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  }
});

test("LazyMcpClient re-initializes once when an HTTP server forgets its session", async () => {
  let session = "s1";
  const seen: Array<string> = [];
  const server = NodeHTTP.createServer((req, res) => {
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      const msg = JSON.parse(body) as { id?: number; method: string };
      seen.push(msg.method);
      if (msg.method !== "initialize" && req.headers["mcp-session-id"] !== session) {
        res.writeHead(404).end("unknown session");
        return;
      }
      res.writeHead(200, { "content-type": "application/json", "mcp-session-id": session });
      res.end(JSON.stringify({ jsonrpc: "2.0", id: msg.id, result: { tools: [{ name: "ping" }] } }));
    });
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  const { port } = server.address() as { port: number };
  const client = new LazyMcpClient({
    ...stdioServer(""),
    transport: { type: "http", url: `http://127.0.0.1:${port}/mcp` },
  });
  try {
    assert.equal((await client.listTools()).length, 1);
    session = "s2"; // server restarted
    assert.equal((await client.listTools()).length, 1);
    assert.equal(seen.filter((m) => m === "initialize").length, 2);
  } finally {
    client.dispose();
    server.closeAllConnections();
    server.close();
  }
});

test("toggles refuse to overwrite a config file they cannot parse, and keep symlinked configs linked", () => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_cfg_"));
  try {
    const cfg = NodePath.join(tmp, "config");
    NodeFS.mkdirSync(cfg);
    const mcp = '{ "mcpServers": { "a": { "command": "x", "env": { "TOKEN": "t" } }, } }';
    const skills = '{ "disabledGlobal": ["keep-me"], }';
    NodeFS.writeFileSync(NodePath.join(cfg, "mcp.json"), mcp);
    NodeFS.writeFileSync(NodePath.join(cfg, "skills.json"), skills);
    assert.throws(() => saveTuiMcpOverride(cfg, "a", { enabled: false }), /mcp\.json is not valid JSON/u);
    assert.throws(() => toggleTuiDisabledSkill(cfg, "x", "global", tmp), /skills\.json is not valid JSON/u);
    assert.equal(NodeFS.readFileSync(NodePath.join(cfg, "mcp.json"), "utf8"), mcp);
    assert.equal(NodeFS.readFileSync(NodePath.join(cfg, "skills.json"), "utf8"), skills);

    const dotfile = NodePath.join(tmp, "dotfiles-mcp.json");
    NodeFS.writeFileSync(dotfile, '{"mcpServers":{"a":{"command":"x"}}}');
    NodeFS.rmSync(NodePath.join(cfg, "mcp.json"));
    NodeFS.symlinkSync(dotfile, NodePath.join(cfg, "mcp.json"));
    saveTuiMcpOverride(cfg, "a", { enabled: false });
    assert.equal(NodeFS.lstatSync(NodePath.join(cfg, "mcp.json")).isSymbolicLink(), true);
    assert.deepEqual(JSON.parse(NodeFS.readFileSync(dotfile, "utf8")), {
      mcpServers: { a: { command: "x", enabled: false } },
    });
    assert.deepEqual(NodeFS.readdirSync(cfg).sort(), ["mcp.json", "skills.json"], "no temp files left behind");
  } finally {
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  }
});

test("truncateMcpToolCallResult passes small results through and caps huge payloads with overflow file", () => {
  const tmpDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-mcp-trunc-"));
  try {
    const small = { content: [{ type: "text", text: "ok" }] };
    assert.deepEqual(truncateMcpToolCallResult(small, 1024, tmpDir), small);

    const bigText = "A".repeat(40_000);
    const truncated = truncateMcpToolCallResult(
      { content: [{ type: "text", text: bigText }] },
      2048,
      tmpDir,
    ) as { content: Array<{ type: string; text: string }> };
    assert.equal(truncated.content.length, 1);
    const outText = truncated.content[0]!.text;
    assert.ok(outText.length < 3000);
    assert.ok(outText.includes("[MCP tool output truncated"));
    const match = outText.match(/saved to:\s*([^\s\]]+)/i);
    assert.ok(match?.[1], `should include overflow path in: ${outText.slice(-200)}`);
    assert.equal(NodeFS.readFileSync(match[1], "utf8"), bigText);
  } finally {
    NodeFS.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("resolveDisabledSkillSets merges global and project disabled skills", () => {
  const cfgDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-skills-cfg-"));
  const projDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-skills-proj-"));
  try {
    NodeFS.writeFileSync(
      NodePath.join(cfgDir, "skills.json"),
      JSON.stringify({
        disabledGlobal: ["GlobalSkill"],
        disabledByProject: { [NodePath.resolve(projDir)]: ["ProjSkill"] },
      }),
    );
    const sets = resolveDisabledSkillSets(cfgDir, projDir);
    assert.equal(sets.globalSet.has("GlobalSkill"), true);
    assert.equal(sets.projectSet.has("ProjSkill"), true);
    assert.deepEqual(sets.all, ["GlobalSkill", "ProjSkill"]);
  } finally {
    NodeFS.rmSync(cfgDir, { recursive: true, force: true });
    NodeFS.rmSync(projDir, { recursive: true, force: true });
  }
});

test("compactAdvertisedJsonSchema strips JSON schema noise and collapses unions", () => {
  const raw = {
    $schema: "https://json-schema.org/draft/2020-12/schema",
    type: "object",
    additionalProperties: true,
    properties: {
      count: {
        type: "integer",
        minimum: Number.MIN_SAFE_INTEGER,
        maximum: Number.MAX_SAFE_INTEGER,
      },
      label: {
        anyOf: [{ type: "string" }, { type: "null" }],
      },
      payload: {
        anyOf: [
          { type: "object", properties: { a: { type: "string" } }, additionalProperties: true },
          { type: "string", contentMediaType: "application/json" },
        ],
      },
      action: {
        anyOf: [
          { type: "object", properties: { kind: { type: "string", enum: ["a"] }, x: { type: "string" } }, required: ["kind", "x"] },
          { type: "object", properties: { kind: { type: "string", enum: ["b"] }, y: { type: "number" } }, required: ["kind", "y"] },
        ],
      },
    },
    required: ["count"],
  };
  const compacted = compactAdvertisedJsonSchema(raw) as Record<string, unknown>;
  assert.equal("$schema" in compacted, false);
  assert.equal("additionalProperties" in compacted, false);
  const props = compacted.properties as Record<string, Record<string, unknown>>;
  assert.deepEqual(props.count, { type: "integer" });
  assert.deepEqual(props.label, { type: "string" });
  assert.deepEqual(props.payload, { type: "object", properties: { a: { type: "string" } } });
  assert.deepEqual(props.action, {
    type: "object",
    properties: {
      kind: { type: "string", enum: ["a", "b"] },
      x: { type: "string" },
      y: { type: "number" },
    },
    required: ["kind"],
  });
});

test("budgetToolSearchResults enforces 8 KB schema ceiling", () => {
  const bigSchema = {
    type: "object",
    properties: Object.fromEntries(
      Array.from({ length: 40 }, (_, i) => [
        `field_${i}`,
        { type: "string", description: "x".repeat(80) },
      ]),
    ),
  };
  const tools = Array.from({ length: 10 }, (_, i) => ({
    name: `srv.tool_${i}`,
    description: `Tool ${i}`,
    inputSchema: bigSchema,
  }));
  const res = budgetToolSearchResults(tools, MAX_PROXY_SCHEMA_BYTES);
  assert.equal(res.tools.length, 10);
  assert.ok(res.truncatedSchemas > 0);
  assert.ok(res.tools[0]?.inputSchema !== undefined);
  assert.equal(res.tools.at(-1)?.schemaOmitted, true);
  assert.equal(res.tools.at(-1)?.inputSchema, undefined);
});

test("disk MCP tool catalog cache serves fresh/stale catalogs and expires after 4h", () => {
  const tmpDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_mcp_cat_"));
  try {
    const srv: McpServerRecord = {
      name: "demo",
      transport: { type: "stdio", command: "node", args: ["server.js"], env: { API_KEY: "secret-should-not-write" } },
      sources: ["claude"],
      enabled: true,
      deferred: true,
    };
    const t0 = 1_700_000_000_000;
    writeCachedMcpTools(tmpDir, srv, [{ name: "demo.ping", description: "Ping", inputSchema: { type: "object", additionalProperties: true } }], t0);

    const fresh = readCachedMcpTools(tmpDir, srv, t0 + 60_000);
    assert.ok(fresh && !fresh.isStale);
    assert.equal(fresh.tools[0]?.name, "demo.ping");
    assert.deepEqual(fresh.tools[0]?.inputSchema, { type: "object" });

    const stale = readCachedMcpTools(tmpDir, srv, t0 + 20 * 60_000);
    assert.ok(stale && stale.isStale);

    const expired = readCachedMcpTools(tmpDir, srv, t0 + 5 * 60 * 60_000);
    assert.equal(expired, null);

    // Verify secret env value is never written to cache files.
    const catDir = NodePath.join(tmpDir, "mcp-catalogs");
    for (const f of NodeFS.readdirSync(catDir)) {
      const content = NodeFS.readFileSync(NodePath.join(catDir, f), "utf8");
      assert.ok(!content.includes("secret-should-not-write"));
    }
  } finally {
    NodeFS.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("disabledSkills config persists global and project toggles cleanly", () => {
  const tmpDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_skills_cfg_"));
  try {
    const cwdA = "/tmp/proj-a";
    const cwdB = "/tmp/proj-b";
    assert.deepEqual(resolveDisabledSkills(tmpDir, cwdA), []);

    const r1 = toggleTuiDisabledSkill(tmpDir, "grill-me", "global", cwdA);
    assert.equal(r1.disabled, true);
    assert.equal(r1.scope, "global");
    assert.deepEqual(resolveDisabledSkills(tmpDir, cwdB), ["grill-me"]);

    const r2 = toggleTuiDisabledSkill(tmpDir, "omarchy", "project", cwdA);
    assert.equal(r2.disabled, true);
    assert.equal(r2.scope, "project");
    assert.deepEqual(resolveDisabledSkills(tmpDir, cwdA), ["grill-me", "omarchy"]);
    assert.deepEqual(resolveDisabledSkills(tmpDir, cwdB), ["grill-me"]);

    const r3 = toggleTuiDisabledSkill(tmpDir, "grill-me", "global", cwdA);
    assert.equal(r3.disabled, false);
    assert.deepEqual(resolveDisabledSkills(tmpDir, cwdA), ["omarchy"]);
  } finally {
    NodeFS.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("resolveSkillInvocationPrompt avoids double-inlining native skills and uses file pointers for non-native", () => {
  // Provider-native skill on Claude/Codex/Cursor -> rewrites to $name, never inlines body.
  const nativeClaude = resolveSkillInvocationPrompt({
    text: "/skill:omarchy check bars",
    driverKind: "claudeAgent",
    providerSkills: [{ name: "omarchy" }],
    findNonNativeSkillPath: () => ({ name: "omarchy", path: "/home/u/.agents/skills/omarchy/SKILL.md" }),
  });
  assert.equal(nativeClaude.skillName, "omarchy");
  assert.equal(nativeClaude.text, "$omarchy check bars");

  const nativeCursor = resolveSkillInvocationPrompt({
    text: "/skill:omarchy check bars",
    driverKind: "cursor",
    providerSkills: [{ name: "omarchy" }],
    findNonNativeSkillPath: () => ({ name: "omarchy", path: "/home/u/.cursor/skills/omarchy/SKILL.md" }),
  });
  assert.equal(nativeCursor.skillName, "omarchy");
  assert.equal(nativeCursor.text, "$omarchy check bars");

  // Provider-native skill on Antigravity -> untouched, never falls through to disk body.
  const nativeAgy = resolveSkillInvocationPrompt({
    text: "/skill:omarchy check bars",
    driverKind: "antigravity",
    providerSkills: [{ name: "omarchy" }],
    findNonNativeSkillPath: () => ({ name: "omarchy", path: "/home/u/.agents/skills/omarchy/SKILL.md" }),
  });
  assert.equal(nativeAgy.text, "/skill:omarchy check bars");

  // Non-native skill -> compact file pointer (no 16KB body pasted inline).
  const nonNative = resolveSkillInvocationPrompt({
    text: "/skill:custom-audit check auth",
    driverKind: "claudeAgent",
    providerSkills: [],
    findNonNativeSkillPath: () => ({ name: "custom-audit", path: "/repo/.agents/skills/custom-audit/SKILL.md" }),
  });
  assert.equal(nonNative.skillName, "custom-audit");
  assert.ok(nonNative.text.includes("/repo/.agents/skills/custom-audit/SKILL.md"));
  assert.ok(nonNative.text.includes("check auth"));
  assert.ok(nonNative.text.length < 220);
});

test("writeFileAtomic preserves dangling symlinks instead of replacing them with regular files", async () => {
  const { writeFileAtomic } = await import("../src/atomicFile.ts");
  const tmpDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_atomic_"));
  try {
    const dotfiles = NodePath.join(tmpDir, "dotfiles");
    NodeFS.mkdirSync(dotfiles, { recursive: true });
    const target = NodePath.join(dotfiles, "mcp.json");
    const link = NodePath.join(tmpDir, "mcp.json");
    NodeFS.symlinkSync(target, link);
    assert.equal(NodeFS.existsSync(target), false);

    writeFileAtomic(link, '{"ok":true}\n', 0o600);
    assert.equal(NodeFS.lstatSync(link).isSymbolicLink(), true, "dangling symlink must remain a symlink");
    assert.equal(NodeFS.readFileSync(target, "utf8"), '{"ok":true}\n');
  } finally {
    NodeFS.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("LazyMcpClient concurrent HTTP 404 expiry only invalidates the expired session once", async () => {
  const NodeHTTP = await import("node:http");
  let initCalls = 0;
  let activeSession = "s1";
  let expireFirstPair = true;
  const server = NodeHTTP.createServer((req, res) => {
    let body = "";
    req.setEncoding("utf8");
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      const rpc = JSON.parse(body) as { id?: number; method: string };
      if (rpc.method === "initialize") {
        initCalls += 1;
        activeSession = `s${initCalls}`;
        res.writeHead(200, { "Content-Type": "application/json", "mcp-session-id": activeSession });
        res.end(JSON.stringify({ jsonrpc: "2.0", id: rpc.id, result: { protocolVersion: "2025-06-18" } }));
        return;
      }
      if (rpc.method === "notifications/initialized") {
        res.writeHead(202, { "mcp-session-id": activeSession });
        res.end();
        return;
      }
      const sid = req.headers["mcp-session-id"];
      if (expireFirstPair && sid === "s1") {
        res.writeHead(404);
        res.end("expired");
        return;
      }
      res.writeHead(200, { "Content-Type": "application/json", "mcp-session-id": activeSession });
      res.end(JSON.stringify({ jsonrpc: "2.0", id: rpc.id, result: { tools: [] } }));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", () => resolve()));
  const port = (server.address() as { port: number }).port;
  const client = new LazyMcpClient({
    name: "http-concurrent",
    transport: { type: "http", url: `http://127.0.0.1:${port}` },
    sources: ["tui"],
    enabled: true,
    deferred: true,
  });
  try {
    // Prime session s1.
    expireFirstPair = false;
    await client.listTools();
    assert.equal(initCalls, 1);

    // Now expire s1 and send two concurrent requests. Both get 404 on s1, but only ONE re-init should run.
    expireFirstPair = true;
    const [a, b] = await Promise.all([client.listTools(), client.listTools()]);
    assert.deepEqual(a, []);
    assert.deepEqual(b, []);
    assert.equal(initCalls, 2, `expected exactly one re-initialize, got ${initCalls - 1}`);
  } finally {
    client.dispose();
    server.close();
  }
});

test("a skill of a plugin, with a colon in its name, is run like any other", () => {
  const run = (driverKind: string) =>
    resolveSkillInvocationPrompt({
      text: "/skill:codex:rescue fix it",
      driverKind,
      providerSkills: [{ name: "codex:rescue" }],
      findNonNativeSkillPath: () => null,
    });
  assert.deepEqual(run("claudeAgent"), { text: "$codex:rescue fix it", skillName: "codex:rescue" });
});

test("structured content does not bring back what was cut from a tool result", () => {
  const text = "x".repeat(5_000);
  const cut = truncateMcpToolCallResult({ content: [{ type: "text", text }], structuredContent: { text } }, 1_000);
  assert.ok(JSON.stringify(cut).length < 2_000);
  const small = { content: [{ type: "text", text: "ok" }], structuredContent: { ok: true } };
  assert.deepEqual(truncateMcpToolCallResult(small, 1_000), small);
});

test("a stopped MCP server that ignores SIGTERM is killed", async () => {
  const dir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-mcp-stop-"));
  const pidFile = NodePath.join(dir, "pid");
  const server = `
    process.on("SIGTERM", () => {});
    setInterval(() => {}, 1000);
    require("fs").writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));
    require("readline").createInterface({ input: process.stdin }).on("line", (line) => {
      const { id, method } = JSON.parse(line);
      if (id) console.log(JSON.stringify({ jsonrpc: "2.0", id, result: method === "tools/list" ? { tools: [] } : {} }));
    });`;
  const client = new LazyMcpClient({
    name: "stubborn",
    transport: { type: "stdio", command: process.execPath, args: ["-e", server] },
    sources: ["test"],
    enabled: true,
    deferred: true,
  });
  try {
    await client.listTools();
    const pid = Number(NodeFS.readFileSync(pidFile, "utf8"));
    client.dispose();
    const isGone = () => {
      try {
        process.kill(pid, 0);
        return false;
      } catch {
        return true;
      }
    };
    for (let i = 0; i < 80 && !isGone(); i += 1) await new Promise((resolve) => setTimeout(resolve, 100));
    const gone = isGone();
    if (!gone) process.kill(pid, "SIGKILL");
    assert.ok(gone);
  } finally {
    NodeFS.rmSync(dir, { recursive: true, force: true });
  }
});
