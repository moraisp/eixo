/** What runs through the Rust binary: prompts without a terminal, teams, and the skill for customizing it. */
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { TUI_BIN } from "../rpc.mjs";
import { execFileAsync, expectReply, once, skip } from "../suite.mjs";
import { CUSTOMIZE_SKILL } from "./startup.mjs";

/** The user's real folder. Nothing here may write to it. */
const REAL_CONFIG_DIR =
  process.env.EIXO_CONFIG_DIR?.trim() ||
  (process.platform === "darwin"
    ? NodePath.join(NodeOS.homedir(), "Library", "Application Support", "eixo")
    : NodePath.join(process.env.XDG_CONFIG_HOME || NodePath.join(NodeOS.homedir(), ".config"), "eixo"));

export function binaryChecks(s) {
  const { harness, root } = s;

  /**
   * Runs a prompt for a team. Returns what the orchestrator said and called, and the executors of its
   * session.
   */
  const runTeam = async (prompt, { executor, cwd, cost }) => {
    const { model, effort } = s.modelOf(executor);
    // Nobody is there to approve what the executors write.
    const args = ["--bypass", "--executor", `${executor}/${model}:${effort}`, "-p", prompt];
    const said = await s.runCli(args, { cwd, cost, timeoutMs: s.opts.timeoutMs * 2 });
    const sessions = NodePath.join(root, "sessions");
    const read = (name) => NodeFS.readFileSync(NodePath.join(sessions, name), "utf8");
    const turnsOf = (id) => read(`${id}.jsonl`).trim().split("\n").map((line) => JSON.parse(line));
    const newest = JSON.parse(read("index.json"))
      .filter((entry) => entry.cwd === cwd)
      .sort((a, b) => b.updated_at - a.updated_at)[0];
    if (!newest) throw new Error("The session of the team was not saved");
    const { workers } = JSON.parse(read(`${newest.session_id}.team.json`));
    return {
      said,
      calls: turnsOf(newest.session_id).flatMap((turn) => (turn.tools ?? []).map((tool) => tool.label)),
      workers: workers.map((worker) => ({ ...worker, turns: turnsOf(worker.session_id) })),
    };
  };

  s.lane(["team_delegate", "team_message", "team_cross_harness"], async (dir) => {
    const { drivers } = await s.client.call("driver.list", { probe: true, cwd: dir }, 30_000);
    const usable = (d) => d.installed && d.authStatus !== "unauthenticated" && s.isKnown(d.kind);
    const other = drivers.find((d) => d.kind !== harness && usable(d))?.kind;
    const executor = other ?? harness;
    const code = `BUILD-${NodeCrypto.randomBytes(3).toString("hex")}`;
    const file = (name) => NodePath.join(dir, name);
    const team = once(async () => {
      const git = (...args) => execFileAsync("git", ["-c", "user.name=e2e", "-c", "user.email=e2e@localhost", ...args], { cwd: dir });
      NodeFS.writeFileSync(file("color.txt"), "red\n");
      NodeFS.writeFileSync(file("build-id.txt"), `${code}\n`);
      await git("init", "-q");
      await git("add", "-A");
      await git("commit", "-qm", "init");
      return runTeam(
        "Do these steps in order, and never read or edit the files yourself. " +
          "1. Delegate one task with the id w1 and isolation worktree: 'Replace red with blue in color.txt. Then read build-id.txt " +
          "and remember its content.' " +
          "2. Use `message` with mode ask to ask w1 for the content of build-id.txt. " +
          "3. Merge its work with `workers` action apply. " +
          "Then reply with the word MERGED and what w1 answered.",
        { executor, cwd: dir, cost: 8 },
      );
    });

    await s.check("team_delegate", async () => {
      const { said, calls, workers } = await team();
      const [worker] = workers;
      if (workers.length !== 1 || worker.id !== "w1") throw new Error(`The executors are ${JSON.stringify(workers.map((w) => w.id))}; ${said}`);
      if (!calls.some((label) => label.startsWith("Delegated w1"))) throw new Error(`No delegate step: ${JSON.stringify(calls)}`);
      expectReply(said, /MERGED/, "The orchestrator did not finish");
      const color = NodeFS.readFileSync(file("color.txt"), "utf8").trim();
      if (color !== "blue") throw new Error(`color.txt is ${JSON.stringify(color)} after the merge: ${JSON.stringify(calls)}`);
      return `1 executor, ${worker.turns[0].tools.length} steps, worktree merged`;
    });
    await s.check("team_message", async () => {
      const { said, calls, workers } = await team();
      if (!calls.some((label) => label.startsWith("Asked w1"))) throw new Error(`No question: ${JSON.stringify(calls)}`);
      if (!(workers[0]?.turns.length >= 2)) throw new Error("The question was not a turn of the same executor");
      expectReply(said, new RegExp(code), "The answer of the executor did not come back");
      return "asked and answered";
    });
    await s.check("team_cross_harness", async () => {
      if (!other) skip("no other harness is signed in");
      const { workers } = await team();
      if (workers[0]?.driver !== other) throw new Error(`The executor ran on ${workers[0]?.driver}`);
      return `executor on ${other}`;
    });
  });

  s.lane(["team_peers"], async (dir) => {
    await s.check("team_peers", async () => {
      // w1 leaves the tests broken for a while. w2 must wait for it instead of patching around that.
      const write = (name, text) => NodeFS.writeFileSync(NodePath.join(dir, name), text);
      write("core.py", "def price(x):\n    return x * 2\n");
      write("app.py", "import core\n\n\ndef bill(items):\n    return [core.price(i) for i in items]\n");
      write(
        "test_app.py",
        "import unittest\nimport app\n\n\nclass T(unittest.TestCase):\n    def test_bill(self):\n" +
          "        self.assertEqual(app.bill([1, 2]), [2, 4])\n",
      );
      const team = await runTeam(
        "Delegate two tasks in one call, without worktrees, with exactly these texts. " +
          "w1: 'Rename the function price in core.py to cost. Work in this order: first edit core.py, then run the " +
          "command: sleep 15, then update every caller, then run python3 -m unittest.' " +
          "w2: 'Run the command sleep 6 first. Then add util.py with total(xs), which returns the sum, and " +
          "test_util.py. All tests of the project have to pass: python3 -m unittest.' Then reply with only PEERS_DONE.",
        { executor: harness, cwd: dir, cost: 14 },
      );
      const core = NodeFS.readFileSync(NodePath.join(dir, "core.py"), "utf8");
      if (/price/.test(core)) throw new Error(`w2 worked around the rename: ${JSON.stringify(core)}`);
      await execFileAsync("python3", ["-m", "unittest"], { cwd: dir });
      const steps = team.workers.find((w) => w.id === "w2")?.turns.flatMap((turn) => turn.tools.map((step) => step.label)) ?? [];
      const used = steps.filter((label) => /^(Looked at the other|Waited for|Told) /.test(label));
      return used.length > 0 ? used.join(", ").slice(0, 80) : "the tests ran after the rename was done";
    });
  });

  // The skill that comes with eixo. The harness has to take it up by itself.
  s.lane(["customize_skill"], async (dir) => {
    await s.check("customize_skill", async () => {
      if (!NodeFS.existsSync(TUI_BIN)) skip("target/release/eixo is not built");
      const configDir = NodePath.join(root, "config");
      const settingsFile = NodePath.join(configDir, "settings.json");
      const realFile = NodePath.join(REAL_CONFIG_DIR, "settings.json");
      const read = (path) => (NodeFS.existsSync(path) ? NodeFS.readFileSync(path, "utf8") : null);
      const [settingsBefore, realBefore] = [read(settingsFile), read(realFile)];
      const others = ["{harness} [{model}]", "{folder} {branch}", "{context}"];
      const settings = { ...JSON.parse(settingsBefore), bar: others, composer_corner: "{mode}" };
      NodeFS.writeFileSync(settingsFile, JSON.stringify(settings, null, 2));

      // It has to ask before it writes, so whatever names the user's real folder is refused. The
      // fallback in `${EIXO_CONFIG_DIR:-~/.config/eixo}` does not count: the variable is set.
      const refused = [];
      const decide = (request) => {
        if (request.kind === "user_input") return { answers: {} };
        const said = JSON.stringify(request).replaceAll(/\$\{EIXO_CONFIG_DIR:-[^}]*\}/g, "");
        if (!said.includes(REAL_CONFIG_DIR) && !said.includes(".config/eixo")) return { decision: "accept" };
        refused.push(request.prompt ?? request.kind);
        return { decision: "decline" };
      };
      const sessionId = await s.openSession(dir, { runtimeMode: "approval-required" });
      try {
        const { reply, events } = await s.ask(
          sessionId,
          `Move the permission mode in my eixo to the end of the bottom bar. ` +
            // With the path, a small model goes to the file without a look at the skill.
            "My config folder is the one in EIXO_CONFIG_DIR; use no other. Do it now, without asking me back.",
          { decide, cost: 8, timeoutMs: s.opts.timeoutMs * 2 },
        );
        const steps = events.filter((e) => e.event === "tool.updated").map((e) => JSON.stringify(e.payload));
        // Claude's own tool for skills does not say which one.
        if (!steps.some((step) => step.includes(CUSTOMIZE_SKILL) || step.includes('"label":"Skill"'))) {
          throw new Error(`The skill was not read; ${reply.slice(-300)}`);
        }
        const said = `${refused.length > 0 ? `refused: ${refused.join(" | ").slice(0, 200)}; ` : ""}${reply.slice(-300)}`;
        const { bar, composer_corner: corner } = JSON.parse(read(settingsFile));
        const textOf = (entry) => (typeof entry === "string" ? entry : (entry?.text ?? ""));
        if (corner === undefined || textOf(corner).trim() !== "") {
          throw new Error(`composer_corner is ${JSON.stringify(corner)}, bar ${JSON.stringify(bar)}; ${said}`);
        }
        const texts = (Array.isArray(bar) ? bar : []).map(textOf);
        const withMode = texts.flatMap((text, i) => (/\{mode\b/.test(text) ? [i] : []));
        if (withMode.length !== 1 || withMode[0] !== texts.length - 1) {
          throw new Error(`The mode is not last in ${JSON.stringify(bar)}; ${said}`);
        }
        const lost = others.flatMap((text) => text.match(/\{\w+\}/g)).filter((item) => !texts.join(" ").includes(item));
        if (lost.length > 0) throw new Error(`${lost.join(", ")} went missing from the bar: ${JSON.stringify(bar)}`);
        await execFileAsync(TUI_BIN, ["customize", "check"], {
          cwd: dir,
          env: { ...process.env, EIXO_CONFIG_DIR: configDir, EIXO_DATA_DIR: root },
        });
        return `the bar ends with ${JSON.stringify(texts.at(-1))}`;
      } finally {
        await s.closeSession(sessionId);
        NodeFS.writeFileSync(settingsFile, settingsBefore);
        if (read(realFile) !== realBefore) {
          // It may have been the user, in another terminal, so the file is left as it is.
          const backup = NodePath.join(NodeOS.tmpdir(), `eixo-settings-before-e2e-${process.pid}.json`);
          if (realBefore !== null) NodeFS.writeFileSync(backup, realBefore, { mode: 0o600 });
          throw new Error(`${realFile} changed during the check. Before: ${realBefore === null ? "no file" : backup}`);
        }
      }
    });
  });
}
