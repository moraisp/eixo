/** The TUI itself, in a real terminal (tmux), the way a user has it: it starts its own daemon, too. */
import { execFile } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { promisify } from "node:util";

import { isolatedEnv, openCleanups, TUI_BIN } from "../rpc.mjs";
import { expectReply, once, skip } from "../suite.mjs";

const run = promisify(execFile);

/** Every overlay that opens without a prompt, by its command and its title. */
const OVERLAYS = {
  "/help": "Shortcuts & Menu",
  "/model": "Model Picker",
  "/harness": "Switch Harness",
  "/settings": "Settings",
  "/status": "Session & Daemon Status",
  "/context": "Context & Auto-Compaction",
  "/usage": "Usage",
  "/mcp": "MCP Servers",
  "/skills": "Skills",
  "/rules": "Rules",
  "/resume": "Resume Session",
};

/** A shell in a terminal of its own. The tmux server is only for it, so it is no part of the user's. */
async function openTerminal(root, cwd, env) {
  const tmux = async (...args) => (await run("tmux", ["-S", NodePath.join(root, "tmux"), "-f", "/dev/null", ...args], { cwd, env })).stdout;
  await tmux("new-session", "-d", "-x", "120", "-y", "40", "env", "PS1=SHELL> ", "bash", "--norc", "--noprofile");
  const close = async () => {
    openCleanups.delete(close);
    await tmux("kill-server").catch(() => {});
  };
  openCleanups.add(close);
  const screen = () => tmux("capture-pane", "-p");
  return {
    close,
    screen,
    keys: (...keys) => tmux("send-keys", ...keys),
    enter: async (text) => {
      await tmux("send-keys", "-l", text);
      await sleep(100);
      await tmux("send-keys", "Enter");
    },
    /** What programs switch on in a terminal, and have to switch off again. */
    modes: async () => {
      const flags = "#{alternate_on} #{mouse_any_flag} #{mouse_sgr_flag} #{keypad_cursor_flag} #{cursor_flag}";
      return (await tmux("display-message", "-p", flags)).trim();
    },
    waitFor: async (pattern, timeoutMs, what) => {
      const deadline = Date.now() + timeoutMs;
      for (;;) {
        const shown = await screen();
        if (typeof pattern === "function" ? pattern(shown) : pattern.test(shown)) return shown;
        if (Date.now() > deadline) {
          const lines = shown.split("\n").filter((line) => /[^\s┃]/.test(line));
          throw new Error(`Timed out waiting for ${what}. The screen:\n${lines.join("\n")}`);
        }
        await sleep(100);
      }
    },
  };
}

export function terminalChecks(s) {
  const { cfg, harness } = s;

  s.lane(
    ["tui_trust", "tui_start", "tui_overlays", "tui_prompt", "tui_queue", "interrupt_recover", "tui_reload", "tui_quit", "tui_resume", "cli_headless"],
    async () => {
      if (!NodeFS.existsSync(TUI_BIN)) throw new Error("target/release/eixo is not built");
      const root = NodePath.join(s.root, "..", `${harness}-tui`);
      const work = NodePath.join(root, "..", `${harness}-tui-work`);
      for (const dir of [work, NodePath.join(root, "config")]) NodeFS.mkdirSync(dir, { recursive: true });
      // Without the quick return, Esc right after a prompt only stops the turn.
      const settings = { title_generation_mode: "heuristic", quick_return_secs: 0 };
      NodeFS.writeFileSync(NodePath.join(root, "config", "settings.json"), JSON.stringify(settings));
      // What makes the TUI ask whether the project is trusted. -p does not ask.
      NodeFS.mkdirSync(NodePath.join(work, ".claude"));
      NodeFS.writeFileSync(NodePath.join(work, ".claude", "settings.json"), "{}");
      const socket = NodePath.join(root, "sock");
      const env = isolatedEnv(root, { EIXO_SOCKET: socket, EIXO_DAEMON_IDLE_MS: "2000", TERM: "xterm-256color" });
      const hasTmux = await run("tmux", ["-V"]).then(() => true, () => false);
      const terminal = hasTmux ? await openTerminal(root, work, env) : null;

      const IDLE = /● Idle|○ (Cold|Reaped)/;
      let lastAnswer = IDLE;
      const TRUST = /Do you trust this project\? \[y\/N\]\s*$/;
      const launch = async (...args) => {
        await terminal.keys("clear", "Enter");
        await terminal.enter([TUI_BIN, cfg.cliFlag, "--model", cfg.model, `--${cfg.effort}`, "--bypass", ...args].join(" "));
        const shown = await terminal.waitFor((text) => TRUST.test(text) || /Ask anything/.test(text), 20_000, "the composer");
        return TRUST.test(shown);
      };
      const start = once(async () => {
        if (!terminal) skip("tmux is not installed");
        await terminal.waitFor(/SHELL>/, 5_000, "the shell");
        const modes = await terminal.modes();
        const asked = await launch();
        if (asked) {
          await terminal.enter("n");
          await terminal.waitFor(/SHELL>\s*$/, 5_000, "the shell after a no");
          await launch();
          await terminal.enter("y");
          await terminal.waitFor(/Ask anything/, 20_000, "the composer after a yes");
        }
        return { modes, asked };
      });
      /** The turns of this lane, which has no proxy to count them. */
      const prompt = async (...texts) => {
        const done = await s.pacer.take(texts.length);
        for (const text of texts) {
          s.meter.turns += 1;
          s.meter.requests.push(Date.now());
          await terminal.enter(text);
        }
        done();
      };
      let conversing = false;
      const converse = once(async () => {
        await start();
        conversing = true;
        await prompt(
          "The label of this project is HERON88. Reply with the word formed by TUI, an underscore and OK.",
          "Run the shell command: sleep 40 && echo SLOW_STEP",
        );
        return terminal.waitFor(/Queued: Run the shell command/, 5_000, "the second prompt in the queue").then(() => null, (err) => err);
      });
      const answered = once(async () => {
        await converse();
        await terminal.waitFor(/TUI_OK/, s.opts.timeoutMs, "the answer");
      });
      const slowRuns = once(async () => {
        await converse();
        return terminal.waitFor(/Running [^\n]*sleep 40[\s\S]*Running · /, s.opts.timeoutMs, "the queued prompt to run its command");
      });
      const interrupted = once(async () => {
        await slowRuns();
        // The next prompt waits in the bar. One Esc takes it back for editing, the next stops the turn, and Enter sends it.
        await terminal.enter("Forget that command. Reply with only the label of this project, in lower case.");
        await terminal.waitFor(/Queued: Forget/, 5_000, "the prompt in the queue");
        await terminal.keys("Escape");
        await terminal.waitFor((shown) => !shown.includes("Queued:") && /│› Forget/.test(shown), 5_000, "the prompt back in the composer");
        await terminal.keys("Escape");
        await terminal.waitFor((shown) => /Interrupted/.test(shown) && IDLE.test(shown), 20_000, "the turn to stop");
        await prompt("");
        await terminal.waitFor((shown) => /^\s+heron88/m.test(shown) && IDLE.test(shown), s.opts.timeoutMs, "the answer after the interrupt");
        lastAnswer = /heron88/;
      });
      const quit = once(async () => {
        const { modes } = await start();
        const inside = await terminal.modes();
        await terminal.enter("/exit");
        await terminal.waitFor(/SHELL>\s*$/, 10_000, "the shell");
        return { before: modes, inside, after: await terminal.modes() };
      });

      try {
        await s.check("tui_trust", async () => {
          if (!(await start()).asked) skip("Claude Code already trusts the folder for temporary files");
          return "a no ends it, a yes starts it";
        });

        await s.check("tui_start", async () => {
          await start();
          return "the composer is there, with a daemon of its own";
        });

        await s.check("tui_overlays", async () => {
          await start();
          for (const [command, title] of Object.entries(OVERLAYS)) {
            await terminal.enter(command);
            await terminal.waitFor((shown) => shown.includes(`╭ ${title} `), 8_000, `${command} to open`);
            await terminal.keys("Escape");
            await terminal.waitFor((shown) => !shown.includes(`╭ ${title} `), 5_000, `${command} to close`);
          }
          return `${Object.keys(OVERLAYS).length} opened and closed`;
        });

        await s.check("tui_prompt", async () => {
          await answered();
          return "answer shown";
        });

        await s.check("tui_queue", async () => {
          const notQueued = await converse();
          if (notQueued) throw notQueued;
          await slowRuns();
          return "queued, and sent after the turn";
        });

        await s.check("interrupt_recover", async () => {
          if (s.caps.turns?.supportsInterrupt === false) skip("it cannot be interrupted");
          await interrupted();
          return "queued, edited, interrupted, answered";
        });

        await s.check("tui_reload", async () => {
          await start();
          // The command of the second prompt would still run.
          if (conversing) await interrupted();
          const shown = lastAnswer;
          await terminal.enter("/reload");
          await terminal.waitFor((text) => /Hot-reloaded/.test(text), 15_000, "the hot-reload confirmation");
          await terminal.waitFor((text) => shown.test(text) && IDLE.test(text) && /Ask anything/.test(text), 20_000, "the conversation after the reload");
          return "hot-reloaded and kept the conversation";
        });

        await s.check("tui_quit", async () => {
          const { before, inside, after } = await quit();
          if (inside === before) throw new Error(`The TUI changed no mode of the terminal: ${inside}`);
          if (after !== before) throw new Error(`The terminal had the modes ${before} (alternate, mouse, sgr, keypad, cursor), and has ${after}`);
          // In two halves, so that the command itself does not match.
          await terminal.enter("stty -a | grep -qE -- '-(icanon|echo|isig)( |;|$)' && echo is-'raw' || echo is-'cooked'");
          await terminal.waitFor(/^is-cooked/m, 5_000, "a terminal that echoes");
          return "the terminal is as before";
        });

        await s.check("tui_resume", async () => {
          await answered();
          await quit();
          if (await launch("-c")) throw new Error("It asks again whether the project is trusted");
          await terminal.waitFor(/HERON88/, 10_000, "the conversation");
          await terminal.enter("/exit");
          await terminal.waitFor(/SHELL>\s*$/, 10_000, "the shell");
          // Also verify the real `eixo --view <session>` binary opens and replays saved turns cleanly.
          const indexPath = NodePath.join(root, "sessions", "index.json");
          const saved = NodeFS.existsSync(indexPath) ? JSON.parse(NodeFS.readFileSync(indexPath, "utf8")) : [];
          const sid = saved[0]?.session_id;
          if (!sid) throw new Error("No saved session id in index.json for --view check");
          await terminal.keys("clear", "Enter");
          await terminal.enter([TUI_BIN, "--view", sid].join(" "));
          await terminal.waitFor(/HERON88/, 10_000, "the saved conversation in --view");
          await terminal.keys("q");
          await terminal.waitFor(/SHELL>\s*$/, 10_000, "the shell after --view quit");
          return "-c and --view show the conversation";
        });

        await s.check("cli_headless", async () => {
          const isContinued = terminal && s.wants("tui_prompt");
          if (isContinued) await quit();
          const args = isContinued
            ? ["-c", "-p", "What is the label of this project? Reply with only the label."]
            : ["-p", "Reply with only HERON88."];
          s.meter.turns += 1;
          s.meter.requests.push(Date.now());
          const said = await s.runCli(args, { cwd: work, env, socket });
          expectReply(said, /HERON88/i, `eixo ${args.join(" ")} printed something else`);
          return isContinued ? "-c -p goes on with the conversation of the TUI" : "-p printed the answer";
        });
      } finally {
        await terminal?.close();
        // The daemon goes by itself when nobody is left.
        await s.until(() => !NodeFS.existsSync(socket), 60_000, "the daemon of the TUI to end").catch((err) => console.log(`  ${err.message}`));
        if (s.opts.keepLogs) console.log(`\n--- Daemon log: TUI, ${harness} ---\n${NodeFS.readFileSync(NodePath.join(root, "logs", "daemon.log"), "utf8")}`);
        NodeFS.rmSync(root, { recursive: true, force: true });
      }
    },
  );
}
