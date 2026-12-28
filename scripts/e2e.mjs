#!/usr/bin/env node
/**
 * Checks eixo against the real harnesses, with cheap models and in directories of its own. See
 * `--help`, and `--list` for what is checked. Build the release binary first.
 */
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { binaryChecks } from "./e2e/checks/binary.mjs";
import { contextChecks } from "./e2e/checks/context.mjs";
import { conversationChecks } from "./e2e/checks/conversation.mjs";
import { HARBOR_CODE, requestChecks } from "./e2e/checks/requests.mjs";
import { runningChecks } from "./e2e/checks/running.mjs";
import { checkProbe, OFF_SERVER, startupChecks, TOOL_SERVER } from "./e2e/checks/startup.mjs";
import { terminalChecks } from "./e2e/checks/terminal.mjs";
import { ALL_FEATURES, printFeatures } from "./e2e/features.mjs";
import { Meter } from "./e2e/proxy.mjs";
import { openCleanups, REPO_ROOT, startDaemon } from "./e2e/rpc.mjs";
import { createSuite } from "./e2e/suite.mjs";

const HARNESSES = {
  cursor: { model: "deepseek-v41-flash-1017", effort: "low", altModel: "composer-2.5", cliFlag: "--cursor", perMinute: 30 },
  antigravity: { model: "gemini-helium", effort: "low", altModel: "gemini-4-hydrogen", cliFlag: "--agy" },
  codex: { model: "gpt-6-luna", effort: "low", altModel: "gpt-6.1-terra", cliFlag: "--codex" },
  claudeAgent: { model: "claude-haiku-5-5", effort: "low", altModel: "claude-sonnet-5-5", cliFlag: "--claude" },
  // Not part of `all`: which models they have depends on the user, so they need `--model`.
  pi: { effort: "low", cliFlag: "--pi" },
  opencode: { effort: "low", cliFlag: "--opencode" },
};
const ALL = Object.keys(HARNESSES).filter((name) => HARNESSES[name].model);
const ALIASES = { agy: "antigravity", claude: "claudeAgent", claudeagent: "claudeAgent", "claude-code": "claudeAgent" };

const HELP = `Usage: node scripts/e2e.mjs [options]
  --harness, -H <list>   cursor, antigravity, codex, claude, pi, opencode, or all: the first four (default: all)
  --model, -m <spec>     Other models: cursor=composer-2.5,codex=gpt-6-luna:low (needed for pi and opencode)
  --only <checks>        Run only these checks, with the turns they need
  --list                 Print what is checked, and what is tested elsewhere
  --rpm <n>              Most requests to a model per minute and harness, 0 for no limit (default: cursor 30)
  --concurrency, -j <n>  Lanes at a time per harness (default: 6)
  --retries <n>          Retry failed checks at escalating effort (low -> medium -> high; default: 2, 0 to disable)
  --timeout <sec>        For one turn (default: 120)
  --json <file>          Write the results to a file
  --keep-logs            Print the logs of the daemons`;

const EFFORT_LADDER = ["low", "medium", "high"];
const nextEffort = (effort) => {
  const index = EFFORT_LADDER.indexOf(effort);
  return index >= 0 && index + 1 < EFFORT_LADDER.length ? EFFORT_LADDER[index + 1] : effort;
};

function usageError(message) {
  console.error(message);
  process.exit(2);
}

function parseArgs(argv) {
  const opts = { harnesses: ALL, models: {}, only: null, perMinute: null, concurrency: 6, retries: 2, timeoutMs: 120_000, jsonPath: null, keepLogs: false };
  const harnessOf = (raw) => ALIASES[raw.toLowerCase()] ?? raw.toLowerCase();
  const args = [...argv];
  const list = () => (args.shift() ?? "").split(",").map((part) => part.trim()).filter(Boolean);
  const number = (name) => {
    const value = Number(args.shift());
    return Number.isFinite(value) && value >= 0 ? value : usageError(`${name} needs a number`);
  };
  while (args.length > 0) {
    const arg = args.shift();
    if (arg === "--harness" || arg === "-H") opts.harnesses = list().flatMap((raw) => (raw === "all" ? ALL : [harnessOf(raw)]));
    else if (arg === "--model" || arg === "-m") {
      for (const part of list()) {
        const [, harness, model, effort] = /^([^=]+)=([^:]+)(?::(.+))?$/.exec(part) ?? usageError(`Not <harness>=<model>: ${part}`);
        opts.models[harnessOf(harness)] = { model, ...(effort ? { effort } : {}) };
      }
    } else if (arg === "--only") opts.only = new Set(list());
    else if (arg === "--rpm") opts.perMinute = number(arg);
    else if (arg === "--concurrency" || arg === "-j") opts.concurrency = Math.max(1, number(arg));
    else if (arg === "--retries") opts.retries = Math.floor(number(arg));
    else if (arg === "--timeout") opts.timeoutMs = Math.max(10, number(arg)) * 1000;
    else if (arg === "--json") opts.jsonPath = args.shift() ?? usageError("--json needs a file");
    else if (arg === "--keep-logs") opts.keepLogs = true;
    else if (arg === "--list") {
      printFeatures();
      process.exit(0);
    } else if (arg === "--help" || arg === "-h") {
      console.log(HELP);
      process.exit(0);
    } else usageError(`Unknown option: ${arg}`);
  }
  const unknown = opts.harnesses.filter((name) => !HARNESSES[name]);
  if (unknown.length > 0 || opts.harnesses.length === 0) usageError(`Unknown harness: ${unknown.join(", ") || "(none)"}. Use ${Object.keys(HARNESSES).join(", ")}.`);
  const noModel = opts.harnesses.filter((name) => !HARNESSES[name].model && !opts.models[name]);
  if (noModel.length > 0) usageError(`${noModel.join(", ")} needs --model <harness>=<model>.`);
  const noCheck = [...(opts.only ?? [])].filter((name) => !ALL_FEATURES.includes(name));
  if (noCheck.length > 0 || opts.only?.size === 0) usageError(`Unknown check: ${noCheck.join(", ") || "(none)"}. See --list.`);
  return opts;
}

/** Runs the checks of one harness, with a daemon of its own. */
async function runHarness(harness, { root, opts, meterOf }) {
  const t0 = Date.now();
  const modelOf = (name) => ({ ...HARNESSES[name], ...opts.models[name] });
  const cfg = modelOf(harness);
  const dir = NodePath.join(root, harness);
  NodeFS.mkdirSync(NodePath.join(dir, "config"), { recursive: true });
  const configure = (name, value) => NodeFS.writeFileSync(NodePath.join(dir, "config", name), JSON.stringify(value, null, 2));
  // A model would write a title for every session here. One check has a daemon where that is on.
  configure("settings.json", { title_generation_mode: "heuristic" });
  configure("mcp.json", {
    mcpServers: {
      [OFF_SERVER]: { command: "true", enabled: false },
      [TOOL_SERVER]: {
        command: process.execPath,
        args: [NodePath.join(REPO_ROOT, "scripts", "e2e", "mcp-server.mjs")],
        env: { E2E_HARBOR_CODE: HARBOR_CODE },
        enabled: false,
      },
    },
  });
  const daemon = await startDaemon(dir, { meterOf, keepLog: opts.keepLogs, label: harness });
  const meter = meterOf(harness);
  const perMinute = opts.perMinute ?? cfg.perMinute ?? 0;
  const checkGroups = [startupChecks, conversationChecks, requestChecks, runningChecks, contextChecks, terminalChecks, binaryChecks];
  const suite = createSuite({ harness, cfg, daemon, meter, meterOf, perMinute, opts });
  suite.modelOf = modelOf;
  suite.isKnown = (name) => Boolean(modelOf(name).model);
  let waitedMs = 0;
  try {
    if (await checkProbe(suite)) {
      for (const add of checkGroups) add(suite);
      await suite.runLanes();
      waitedMs += suite.pacer.waitedMs;

      let retryEffort = cfg.effort;
      for (let attempt = 1; attempt <= opts.retries; attempt += 1) {
        const failed = [...suite.results.entries()].filter(([, r]) => r.status === "FAIL").map(([name]) => name);
        if (failed.length === 0) break;
        retryEffort = nextEffort(retryEffort);
        console.log(`\n  ↻ [${harness}] retry ${attempt}/${opts.retries} at effort=${retryEffort} for ${failed.length} failed check(s): ${failed.join(", ")}`);
        const retryCfg = { ...cfg, effort: retryEffort };
        const retryModelOf = (name) => (name === harness ? retryCfg : modelOf(name));
        const retrySuite = createSuite({
          harness,
          cfg: retryCfg,
          daemon,
          meter,
          meterOf,
          perMinute,
          opts: { ...opts, only: new Set(failed) },
          runPrefix: `r${attempt}-`,
        });
        retrySuite.caps = suite.caps;
        retrySuite.altModel = suite.altModel;
        retrySuite.modelOf = retryModelOf;
        retrySuite.isKnown = suite.isKnown;
        for (const add of checkGroups) add(retrySuite);
        await retrySuite.runLanes();
        waitedMs += retrySuite.pacer.waitedMs;
        for (const [name, result] of retrySuite.results) {
          const detail = result.status === "PASS" ? `${result.detail ? `${result.detail} ` : ""}(retried at ${retryEffort})` : result.detail;
          suite.results.set(name, { ...result, detail });
        }
      }
    }
  } finally {
    await daemon.stop();
  }
  return { harness, model: `${cfg.model}:${cfg.effort}`, elapsedMs: Date.now() - t0, waitedMs, results: suite.results };
}

function printResults(runs, meters) {
  const width = 20;
  const cell = ({ status, ms }) => {
    const color = { PASS: 32, SKIP: 33, FAIL: 31 }[status];
    return `\x1b[${color}m${`${status} ${(ms / 1000).toFixed(1)}s`.padEnd(width)}\x1b[0m`;
  };
  const rule = "-".repeat(26 + width * runs.length);
  console.log(`\n${"Check".padEnd(26)}${runs.map((run) => run.harness.padEnd(width)).join("")}\n${rule}`);
  for (const name of ALL_FEATURES.filter((name) => runs.some((run) => run.results.has(name)))) {
    console.log(name.padEnd(26) + runs.map((run) => (run.results.has(name) ? cell(run.results.get(name)) : "—".padEnd(width))).join(""));
  }
  console.log(rule);
  for (const run of runs) {
    const count = (status) => [...run.results.values()].filter((result) => result.status === status).length;
    const retried = [...run.results.values()].filter((result) => result.status === "PASS" && /\(retried at /.test(result.detail ?? "")).length;
    const retriedNote = retried > 0 ? ` (${retried} on retry)` : "";
    const waited = run.waitedMs > 1000 ? `, ${(run.waitedMs / 1000).toFixed(0)}s of waiting for the limit in its lanes` : "";
    console.log(
      `${run.harness} (${run.model}): ${count("PASS")} passed${retriedNote}, ${count("SKIP")} skipped, ${count("FAIL")} failed; ` +
        `${run.turns} turns, about ${run.requests} requests, ${(run.elapsedMs / 1000).toFixed(0)}s${waited}`,
    );
    for (const [name, result] of run.results) if (result.status === "FAIL") console.log(`  FAIL ${name}: ${result.detail}`);
  }
  for (const [name, { turns }] of meters) {
    if (!runs.some((run) => run.harness === name)) console.log(`${name}: ${turns} turns as an executor of the others`);
  }
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  // Short, because the path of a socket may have about 100 characters.
  const root = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_e2e_"));
  const cleanup = async () => {
    await Promise.allSettled([...openCleanups].map((undo) => undo()));
    NodeFS.rmSync(root, { recursive: true, force: true });
  };
  for (const [signal, code] of Object.entries({ SIGINT: 130, SIGTERM: 143 })) {
    process.on(signal, () => void cleanup().finally(() => process.exit(code)));
  }

  const meters = new Map();
  const meterOf = (harness) => {
    if (!meters.has(harness)) meters.set(harness, new Meter());
    return meters.get(harness);
  };
  const t0 = Date.now();
  let runs;
  try {
    // Every harness has limits of its own, so they need not wait for each other.
    runs = await Promise.all(opts.harnesses.map((harness) => runHarness(harness, { root, opts, meterOf })));
  } finally {
    await cleanup();
  }
  for (const run of runs) Object.assign(run, { turns: meterOf(run.harness).turns, requests: meterOf(run.harness).requests.length });
  printResults(runs, meters);
  console.log(`\n${((Date.now() - t0) / 1000).toFixed(0)}s in all`);
  if (opts.jsonPath) {
    const report = { timestamp: new Date().toISOString(), elapsedMs: Date.now() - t0, runs: runs.map((run) => ({ ...run, results: Object.fromEntries(run.results) })) };
    NodeFS.writeFileSync(opts.jsonPath, `${JSON.stringify(report, null, 2)}\n`);
  }
  process.exit(runs.some((run) => run.results.size === 0 || [...run.results.values()].some((r) => r.status === "FAIL")) ? 1 : 0);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
