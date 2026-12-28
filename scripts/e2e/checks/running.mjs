/** A turn that is running: steering it, stopping it, going on with it, and what stays in the background. */
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

import { checkBareContext } from "../context.mjs";
import { textOf } from "../rpc.mjs";
import { expectReply, once, skip } from "../suite.mjs";

export function runningChecks(s) {
  const { client, harness } = s;
  const { turns = {} } = s.caps;
  const howToBackground = {
    // Upstream closes the item of a daemon when the turn ends. Any other command keeps the turn open.
    antigravity: "with the IsDaemon option of your shell tool",
    claudeAgent: "with the background option of your shell tool",
    codex: "as a command of its own that you leave running after the first output, without `&`, nohup or the like",
  }[harness];

  // Headless, so that this turn also shows what such a session is told.
  s.lane(["active_steer", "background_task", "context_headless"], async (dir) => {
    const ticks = NodePath.join(dir, "ticks.txt");
    const sessionId = await s.openSession(dir, { headless: true });
    const background =
      `First start this shell command in the background, ${howToBackground}, and do not wait for it: ` +
      `for i in $(seq 600); do echo BG_TICK | tee -a ${ticks}; sleep 0.5; done\nWhile that keeps running, `;
    const text =
      `${howToBackground ? background : ""}run the shell command \`sleep 8 && echo SLOW_STEP\` in the foreground, ` +
      "wait for it to finish, then reply with only SLOW_DONE.";
    const messageId = `steer:e2e:${sessionId}`;
    const steered = once(async () => {
      const done = await s.pacer.take(4);
      try {
        const mark = await s.startSlowCommand(sessionId, text, "SLOW_STEP");
        await client.call("turn.steer", {
          sessionId,
          messageId,
          text: "One addition: after SLOW_DONE, end your reply with the word STEER_OK.",
        });
        const turn = await s.turnEnd(sessionId, mark);
        // OpenCode 2's steerTurn moves a running foreground shell to the background so the model
        // reads the steer right away, then delivers SLOW_DONE + STEER_OK in the completion wake turn.
        const hasBgSlow = (e) =>
          (e?.payload?.backgroundTasks ?? e?.payload?.tasks ?? []).some((task) => JSON.stringify(task).includes("SLOW_STEP"));
        const firstEnd = turn.events.findLast((e) => e.event === "turn.completed");
        const backgroundedSlow = turn.events.some(
          (e) => (e.event === "background_tasks.updated" || e.event === "turn.completed") && hasBgSlow(e),
        );
        if (!hasBgSlow(firstEnd) && (!backgroundedSlow || /STEER_OK/.test(turn.reply))) return turn;
        const turn1Count = turn.events.length;
        const allEvents = () => client.since(sessionId, mark);
        const ends = () => allEvents().filter((e) => e.event === "turn.completed");
        const starts = () => allEvents().filter((e) => e.event === "turn.started");
        await s.until(
          () => ends().length > 1 && ends().length >= starts().length && !hasBgSlow(ends().at(-1)),
          30_000,
          "the backgrounded command's continuation turn",
        );
        const finalEnd = ends().at(-1)?.payload;
        if (finalEnd?.status !== "completed") {
          throw new Error(`The continuation turn ended as ${finalEnd?.status}: ${JSON.stringify(finalEnd?.failure)}`);
        }
        const events = allEvents();
        const followUpReply = textOf(events.slice(turn1Count));
        return { ...turn, events, reply: followUpReply || textOf(events) };
      } finally {
        done();
      }
    });
    try {
      await s.check("active_steer", async () => {
        if (turns.supportsActiveSteering === false && turns.supportsSteeringByInterruptRestart === false) skip("it cannot steer");
        // A steer joins the running turn. Stopping and restarting it would kill the user's command.
        const { events, reply } = await steered();
        expectReply(reply, /STEER_OK/, "The steer was not followed");
        expectReply(reply, /SLOW_DONE/, "The steer replaced the task");
        const statuses = events.filter((e) => e.event === "steer.updated" && e.payload?.messageId === messageId).map((e) => e.payload.status);
        // The TUI sends a cancelled steer again. Cursor does not report when it reads one.
        const delivered = harness === "cursor" ? "sent" : "completed";
        if (!statuses.includes(delivered) || statuses.includes("cancelled")) {
          throw new Error(`Expected the steer to be reported as ${delivered}, got ${statuses.join(", ")}`);
        }
        return `followed in the same turn (${statuses.join(" -> ")})`;
      });

      await s.check("background_task", async () => {
        if (!howToBackground) skip("it does not say what still runs after a turn");
        const { reply } = await steered();
        const tasks = () => client.since(sessionId, 0).findLast((e) => e.event === "background_tasks.updated")?.payload.tasks ?? [];
        const task = await s.until(() => tasks()[0], 5_000, "a background task").catch((err) => {
          throw new Error(`${err.message}; ${reply.slice(0, 200)}`);
        });
        // The TUI shows this file, so it has to be where the output goes.
        const log = () => (task.logPath && NodeFS.existsSync(task.logPath) ? NodeFS.readFileSync(task.logPath, "utf8") : "");
        const output = () => log().split("\n").filter((line) => line.trim() === "BG_TICK").length;
        await s.until(() => output() > 0, 5_000, "its output").catch((err) => {
          throw new Error(`${err.message}; ${task.logPath} has ${JSON.stringify(log().slice(0, 300))}`);
        });
        const stopped = await client.call("background.stop", { sessionId, taskId: task.taskId });
        if (!stopped?.ok) throw new Error(`Stopping it gave ${JSON.stringify(stopped)}`);
        await s.until(() => tasks().length === 0, 10_000, "the task to leave the list");
        await sleep(300);
        const size = NodeFS.statSync(ticks).size;
        await sleep(1_500);
        if (NodeFS.statSync(ticks).size !== size) throw new Error(`It still runs after it was stopped (${stopped.method})`);
        return `output shown, stopped (${stopped.method})`;
      });

      await s.check("context_headless", async () => {
        const { nativeThreadId } = await steered();
        return checkBareContext(s, sessionId, nativeThreadId, text, []);
      });
    } finally {
      await s.closeSession(sessionId);
    }
  });

  // No pictures and no user, but a terminal: neither our tools nor notes about them.
  s.lane(["turn_resume", "context_without_user"], async (dir) => {
    const sessionId = await s.openSession(dir, { mediaEnabled: false, userPresent: false });
    const text =
      "Run the shell command `sleep 12 && echo RESUME_STEP` in the foreground (do NOT background it). " +
      "After it finishes, reply with only RESUME_DONE_42.";
    const interrupted = once(async () => {
      const done = await s.pacer.take(2);
      try {
        const mark = await s.startSlowCommand(sessionId, text, "RESUME_STEP");
        const res = await client.call("turn.interrupt", { sessionId });
        if (!res?.interrupted) throw new Error(`turn.interrupt gave ${JSON.stringify(res)}`);
        return await s.turnEnd(sessionId, mark, { wanted: "interrupted", timeoutMs: 25_000 });
      } finally {
        done();
      }
    });
    try {
      await s.check("turn_resume", async () => {
        if (turns.supportsInterrupt === false) skip("it cannot be interrupted");
        await interrupted();
        const done = await s.pacer.take(3);
        try {
          const mark = client.mark(sessionId);
          const res = await client.call("turn.resume", { sessionId, reason: "manual" });
          const mode = { antigravity: "fallback", codex: "native", claudeAgent: "native", cursor: "native" }[harness];
          if (!res?.runId || (mode && res.mode !== mode)) throw new Error(`Expected ${mode ?? "any"} resume, got ${JSON.stringify(res)}`);
          const { events } = await s.turnEnd(sessionId, mark);
          const started = events.find((e) => e.event === "turn.started")?.payload;
          if (!started?.isContinuation || !started?.isResume) throw new Error(`It is no continuation: ${JSON.stringify(started)}`);
          return `interrupted -> ${res.mode} -> completed`;
        } finally {
          done();
        }
      });
      await s.check("context_without_user", async () => {
        const { nativeThreadId } = await interrupted();
        return checkBareContext(s, sessionId, nativeThreadId, text, ["agent_spawning"]);
      });
    } finally {
      await s.closeSession(sessionId);
    }
  });
}
