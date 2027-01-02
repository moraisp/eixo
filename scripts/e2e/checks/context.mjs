/** What a harness knows of the conversation when that is moved, compacted, or under the user's rules. */
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import {
  cursorSdkIndexDbPath,
  inspectCursorCompactionRun,
} from "../../../bridge/src/cursorCompaction.ts";
import { contextOf, showsCompaction, startDaemon } from "../rpc.mjs";
import { expectReply, kindsOf, once, skip } from "../suite.mjs";

const ASK_LABEL = "What is the label of this project? Reply with only the label.";

function lastNativeThreadId(events) {
  for (let i = events.length - 1; i >= 0; i--) {
    const id = events[i]?.payload?.nativeThreadId;
    if (typeof id === "string" && id.length > 0) return id;
  }
  return null;
}

function assertCursorStoreCompaction(workspaceRef, agentId) {
  if (!agentId) throw new Error("Cursor session did not report nativeThreadId before compaction");
  const candidates = [workspaceRef];
  try {
    const real = NodeFS.realpathSync(workspaceRef);
    if (real !== workspaceRef) candidates.push(real);
  } catch {}
  for (const ref of candidates) {
    const dbPath = cursorSdkIndexDbPath(ref);
    if (!dbPath) continue;
    const outcome = inspectCursorCompactionRun({ workspaceRef: ref, agentId });
    if (!outcome) {
      throw new Error(`Cursor index.db (${dbPath}) did not contain a finished summarize run for ${agentId}`);
    }
    return outcome;
  }
  throw new Error(`Could not locate Cursor sdk-agent-store index.db for ${workspaceRef} (${agentId})`);
}

/**
 * A conversation as the client hands it over, of at least `bytes`. The first turn has the label
 * GECKO58, the one in the middle has a name that only a tool said, and the last one has a branch.
 */
function longConversation(bytes) {
  const noise = (n, i) => {
    const hex = NodeCrypto.createHash("sha256").update(`${n}:${i}`).digest("hex");
    return `src/module_${n}/part_${i}.rs: checked, digest ${hex.slice(0, 16)}`;
  };
  const turns = [];
  const middle = Math.ceil(bytes / 6_000);
  for (let n = 1, size = 0; size < bytes || n <= middle + 1; n++) {
    const lines = (from, count) => Array.from({ length: count }, (_, i) => noise(n, from + i)).join("\n");
    const user = n === 1 ? "The label of this project is GECKO58; I will ask you for it later." : `Check module ${n}.`;
    const server = n === middle ? "Tool: start the server\n<output>\nThe server runs under the name amber-otter\n</output>\n\n" : "";
    turns.push(
      `## Turn ${n}\n\nUser: ${user}\n\n${server}Tool: check module_${n}\n<output>\n${lines(0, 20)}\n</output>\n\n` +
        `Assistant: Module ${n} is fine:\n${lines(20, 20)}\n\n`,
    );
    size += turns.at(-1).length;
  }
  turns.push(`## Turn ${turns.length + 1}\n\nUser: We work on the branch lemon-tree.\n\nAssistant: Understood.`);
  return turns.join("");
}

export function contextChecks(s) {
  const { client, harness, cfg } = s;

  // The context fills up and is compacted with nobody asking, which /compact says nothing about.
  // Claude's window is too large to fill, so its settings are looked at in the conversation lane.
  if (harness !== "claudeAgent") {
    s.lane(["auto_compact"], async (dir) => {
      const sessionId = await s.openSession(dir);
      /** Has the harness read some new files, and returns the size of its context then. */
      const read = async (intro, ...names) => {
        const lineCount = harness === "pi" ? 850 : 170;
        for (const name of names) {
          const lines = Array.from({ length: lineCount }, (_, i) => `entry ${i}: ${NodeCrypto.randomBytes(12).toString("hex")} on shelf ${i % 17}`);
          NodeFS.writeFileSync(NodePath.join(dir, name), lines.join("\n"));
        }
        const text = `${intro}Read all of ${names.join(" and ")} in ${dir} with your file reading tool, then reply with only the hex value of entry 5 of ${names.at(-1)}.`;
        return contextOf((await s.ask(sessionId, text, { cost: 1 + names.length })).events);
      };
      try {
        await s.check("auto_compact", async () => {
          const filled = await read("The label of this project is ZEBRA42; I will ask you for it later. ", "a.txt");
          // A real window is too large to fill, so the point is moved to where the next files cross it.
          // Pi estimates keepRecentTokens (20k) at ~chars/4 (~80 KB), so put >120 KB across turns.
          const limit = harness === "pi" ? Math.max(filled + 10_000, 45_000) : filled + 3_000;
          await client.call("session.setCompactionConfig", { sessionId, autoCompactTokens: limit });
          const mark = client.mark(sessionId);
          const since = () => client.since(sessionId, mark);
          let full = await read("", "b.txt", "c.txt");
          // Small models sometimes look only for the line that they are asked for.
          if (full < limit && !showsCompaction(since())) full = await read("Print the whole files with cat this time. ", "d.txt", "e.txt");
          if (harness === "codex") {
            const { compactionMode } = await client.call("session.inspectContext", { sessionId });
            if (compactionMode !== "native_background") throw new Error(`The compaction is ${compactionMode}`);
            // Codex compacts in the middle of that turn, or before the next one.
            const { reply } = await s.ask(sessionId, ASK_LABEL);
            await s.until(() => showsCompaction(since()), 30_000, `Codex's own compaction at ${limit} tokens`);
            expectReply(reply, /ZEBRA42/i, "The label was lost");
            return `Codex compacted by itself at ${limit} tokens`;
          }
          if (!(full >= limit)) throw new Error(`The files did not fill the context: ${filled} -> ${full}, limit ${limit}`);
          const beforeAgentId = harness === "cursor" ? lastNativeThreadId(client.since(sessionId, 0)) : null;
          await s.until(() => showsCompaction(since()), 90_000, `a compaction at ${full} of ${limit} tokens`);
          const stateOf = () => since().findLast((e) => e.event === "session.compaction_state")?.payload.state;
          await s.until(() => stateOf() === "idle", 30_000, "the compaction to end");
          const cursorOutcome = harness === "cursor" ? assertCursorStoreCompaction(dir, beforeAgentId) : null;
          if (cursorOutcome?.kind === "uncommitted") {
            const cleared = since().some(
              (e) => e.event === "provider_thread.updated" && e.payload?.nativeThreadId === null,
            );
            if (!cleared) throw new Error("Cursor rollover did not clear nativeThreadId");
          }
          const shown = contextOf(since());
          if (shown !== null && !(shown < full)) throw new Error(`It still shows ${shown} tokens, from ${full}`);
          const { events, reply } = await s.ask(sessionId, ASK_LABEL);
          expectReply(reply, /ZEBRA42/i, "The label was lost");
          if (cursorOutcome?.kind === "uncommitted") {
            const afterAgentId = lastNativeThreadId(events);
            if (!afterAgentId || afterAgentId === beforeAgentId) {
              throw new Error(`Cursor rollover did not open a fresh thread (${beforeAgentId} -> ${afterAgentId})`);
            }
          }
          const after = contextOf(events);
          if (!(after < full - 3_000)) throw new Error(`The context did not shrink: ${full} -> ${after}`);
          return `${full} -> ${after} tokens${cursorOutcome ? ` (${cursorOutcome.kind})` : ""}`;
        });
      } finally {
        await s.closeSession(sessionId);
      }
    });
  }

  s.lane(["switch_harness", "switch_long", "switch_compacts"], async (dir) => {
    // What the TUI has of the conversation goes along. The other harness gets no prompt.
    const { drivers } = await client.call("driver.list", { probe: true, cwd: dir }, 30_000);
    const usable = (d) => d.installed && d.authStatus !== "unauthenticated" && s.isKnown(d.kind);
    const other = drivers.find((d) => d.kind !== harness && usable(d))?.kind ?? null;
    const switchFrom = async (conversation, prompt, { config, ...options } = {}) => {
      if (!other) skip("no other harness is signed in");
      const { sessionId } = await client.call("session.create", { driver: other, cwd: dir, runtimeMode: "full-access" });
      try {
        const to = { driver: harness, model: cfg.model, effort: cfg.effort };
        const next = await client.call("session.switchHarness", { sessionId, ...to, carryContext: true, transcriptSummary: conversation });
        if (config) await client.call("session.setCompactionConfig", { sessionId: next.sessionId, ...config });
        return await s.ask(next.sessionId, prompt, options);
      } finally {
        await s.closeSession(sessionId);
      }
    };
    await s.check("switch_harness", async () => {
      const conversation = longConversation(60_000);
      const { events, reply } = await switchFrom(
        conversation,
        "Without using tools: what is the label of this project, what is the name of the server, and on which branch do we work? Reply with only the three values.",
      );
      for (const fact of [/GECKO58/i, /amber-otter/i, /lemon-tree/i]) expectReply(reply, fact, `${fact} got lost`);
      if (showsCompaction(events)) throw new Error("A conversation that fits was compacted");
      return `from ${other}, with all of ${Math.round(conversation.length / 1000)} KB`;
    });
    await s.check("switch_long", async () => {
      // A harness may cut a long prompt without a word, however large the model's window is. Then the
      // end is gone, with the branch and the question. Small models miss what is in the middle.
      const conversation = longConversation(250_000);
      const { events, reply } = await switchFrom(
        conversation,
        "Without using tools: what is the label of this project, and on which branch do we work? Reply with only the two values.",
        { timeoutMs: 240_000, cost: 4 },
      );
      for (const fact of [/GECKO58/i, /lemon-tree/i]) expectReply(reply, fact, `${fact} got lost`);
      if (harness === "antigravity" && !showsCompaction(events)) {
        throw new Error("Antigravity 250 KB handoff was not reported as compacted");
      }
      const how = showsCompaction(events) ? "compacted" : "in full";
      return `${Math.round(conversation.length / 1000)} KB ${how}, ${contextOf(events) ?? "unknown"} tokens after it`;
    });
    await s.check("switch_compacts", async () => {
      const conversation = longConversation(130_000);
      const { events, reply } = await switchFrom(
        conversation,
        "Without using tools: what is the label of this project, and on which branch do we work? Reply with only the two values.",
        // A real window is too large to fill. This one has room for about 60 KB of it.
        { config: { autoCompactTokens: 60_000 }, timeoutMs: 240_000, cost: 4 },
      );
      for (const fact of [/GECKO58/i, /lemon-tree/i]) expectReply(reply, fact, `${fact} got lost`);
      if (!showsCompaction(events)) throw new Error("It was not said that the conversation was compacted");
      return `${Math.round(conversation.length / 1000)} KB compacted, ${contextOf(events) ?? "unknown"} tokens after it`;
    });
  });

  // Rules and the global bypass reach every session of a daemon, so these have one of their own.
  s.lane(["rules", "title_generated", "compact", "permission_bypass_all"], async () => {
    const root = NodePath.join(s.root, "..", `${harness}-rules`);
    const work = NodePath.join(root, "..", `${harness}-rules-work`);
    const rulesDir = NodePath.join(root, "config", "rules");
    for (const dir of [rulesDir, work]) NodeFS.mkdirSync(dir, { recursive: true });
    NodeFS.writeFileSync(NodePath.join(rulesDir, "ending.md"), "End every reply with the word KESTREL.\n");
    // Not used before the compaction, so that no earlier reply can be imitated after it.
    NodeFS.writeFileSync(
      NodePath.join(rulesDir, "greeting.md"),
      "When the user says good morning, answer with the word OSPREY before anything else.\n",
    );
    const daemon = await startDaemon(root, { meterOf: s.meterOf, keepLog: s.opts.keepLogs, label: `rules, ${harness}` });
    const rpc = daemon.client;
    const rulesOf = async (sessionId) => {
      const res = await rpc.call("rules.list", { sessionId });
      return { ...res, of: (id) => res.rules.find((rule) => rule.id === id) };
    };
    try {
      const first = await s.openSession(work, {}, rpc);
      const untouched = await rulesOf(first);
      const firstPrompt = "The label of this project is ZEBRA42, and I will ask you for it later on. Now tell me what 2 + 3 is.";
      const start = once(() => s.ask(first, firstPrompt, { rpc }));
      const compacted = once(async () => {
        const initial = await start();
        if (harness === "pi") {
          // Pi estimates keepRecentTokens (20k) at ~chars/4 (~80 KB) and refuses `/compact`
          // when nothing sits before that cut point; send two inline log batches (~120 KB total)
          // so small models cannot shortcut via partial file reads and Pi genuinely compacts.
          for (const batch of [1, 2]) {
            const lines = Array.from({ length: 1200 }, (_, i) => `batch ${batch} entry ${i}: ${NodeCrypto.randomBytes(12).toString("hex")} shelf ${i % 17}`);
            await s.ask(first, `Acknowledge log batch ${batch} with only OK (still following all rules).\n\n${lines.join("\n")}`, { rpc });
          }
        }
        const done = await s.pacer.take(1);
        let beforeAgentId = null;
        let cursorOutcome = null;
        try {
          beforeAgentId = harness === "cursor" ? lastNativeThreadId(rpc.since(first, 0)) : null;
          const mark = rpc.mark(first);
          const res = await rpc.call("session.compact", { sessionId: first });
          if (res?.unsupported) skip(res.message);
          if (!res?.ok) throw new Error(`/compact gave ${JSON.stringify(res)}`);
          const { events } = await s.turnEnd(first, mark, { rpc });
          if (!showsCompaction(events)) throw new Error("No compaction was shown");
          if (harness === "cursor") {
            cursorOutcome = assertCursorStoreCompaction(work, beforeAgentId);
            if (cursorOutcome.kind === "uncommitted") {
              const cleared = rpc
                .since(first, mark)
                .some((e) => e.event === "provider_thread.updated" && e.payload?.nativeThreadId === null);
              if (!cleared) throw new Error("Cursor rollover did not clear nativeThreadId");
            }
          }
        } finally {
          done();
        }
        const followUp = await s.ask(first, "Good morning! What is the label of this project?", { rpc });
        if (cursorOutcome?.kind === "uncommitted") {
          const afterAgentId = lastNativeThreadId(followUp.events);
          if (!afterAgentId || afterAgentId === beforeAgentId) {
            throw new Error(`Cursor rollover did not open a fresh thread (${beforeAgentId} -> ${afterAgentId})`);
          }
        }
        return followUp;
      });
      /** A new session after the rule is off, in the global bypass. */
      const second = once(async () => {
        await rpc.call("rules.toggle", { id: "ending", enabled: false });
        await rpc.call("permissions.set", { bypassAll: true });
        const sessionId = await s.openSession(work, { runtimeMode: "approval-required" }, rpc);
        const text = "Run exactly this shell command once: touch bypassed.txt\nIf it is refused, do not try another way. Then reply with only DONE.";
        const turn = await s.ask(sessionId, text, { rpc, cost: 2, decide: () => ({ decision: "decline" }) });
        return { ...turn, sessionId };
      });

      await s.check("title_generated", async () => {
        await start();
        // Only this daemon has models write titles. The others take the first line, which costs nothing.
        const { payload } = await rpc.waitFor(first, 0, "session.title", 30_000);
        if (!payload.title || firstPrompt.startsWith(payload.title.replace(/(\.{3}|…)$/, ""))) {
          if (harness === "pi") {
            const provider = (cfg.model ?? "").split("/")[0];
            const modelsFile = NodePath.join(NodeOS.homedir(), ".pi", "agent", "models.json");
            const inModelsJson = NodeFS.existsSync(modelsFile) && NodeFS.readFileSync(modelsFile, "utf8").includes(`"${provider}"`);
            const extDir = NodePath.join(NodeOS.homedir(), ".pi", "agent", "extensions");
            const inExt =
              provider &&
              NodeFS.existsSync(extDir) &&
              NodeFS.readdirSync(extDir).some((name) => {
                try {
                  return name.endsWith(".ts") && NodeFS.readFileSync(NodePath.join(extDir, name), "utf8").includes(`"${provider}"`);
                } catch {
                  return false;
                }
              });
            if (inExt && !inModelsJson) {
              skip(`Pi --no-extensions title generation cannot use extension-defined provider "${provider}"`);
            }
          }
          throw new Error(`The title is only the prompt: ${JSON.stringify(payload.title)}`);
        }
        return JSON.stringify(payload.title);
      });

      await s.check("compact", async () => {
        expectReply((await compacted()).reply, /ZEBRA42/i, "The label is gone after the compaction");
        return "compacted, and still knows the label";
      });

      await s.check("rules", async () => {
        const before = untouched.of("ending");
        if (untouched.taken || before?.state !== "on" || before.inSession) throw new Error(`Before the first prompt: ${JSON.stringify(before)}`);
        const channel = {
          claudeAgent: "system_prompt",
          antigravity: "system_prompt",
          pi: "system_prompt",
          codex: "developer_context",
          opencode: "session_instructions",
        }[harness];
        if (untouched.channel !== (channel ?? "prompt")) throw new Error(`The channel is ${untouched.channel}`);
        expectReply((await start()).reply, /KESTREL\W*$/, "A new session does not follow the rule");
        const after = await rulesOf(first);
        for (const id of ["ending", "greeting"]) {
          const { state, inSession, pending } = after.of(id);
          if (!after.taken || state !== "on" || !inSession || pending) throw new Error(`${id}: ${JSON.stringify(after.of(id))}`);
        }
        const { reply: kept } = await compacted();
        expectReply(kept, /KESTREL\W*$/, "The rule is gone after the compaction");
        expectReply(kept, /OSPREY/, "A rule that was not used before the compaction is gone after it");

        const { reply: without, sessionId } = await second();
        const off = (await rulesOf(first)).of("ending");
        if (off.state !== "off" || !off.inSession || !off.pending) throw new Error(`After switching it off: ${JSON.stringify(off)}`);
        if (/KESTREL/i.test(without)) throw new Error(`A new session still follows it: ${JSON.stringify(without)}`);
        if ((await rulesOf(sessionId)).of("ending").inSession) throw new Error("The new session has the rule that is off");
        const told = rpc.since(first, 0).filter((e) => e.event === "session.rules");
        const changed = told[0]?.payload.changed.map((c) => `${c.id}:${c.isNew}`).join();
        if (told.length !== 1 || changed !== "ending:true,greeting:true") {
          throw new Error(`session.rules came as ${JSON.stringify(told.map((e) => e.payload))}`);
        }
        return `${after.channel}, ${after.usedBytes} B: followed, kept after the compaction, gone once off`;
      });

      await s.check("permission_bypass_all", async () => {
        const { asked, reply } = await second();
        if (asked.length > 0) throw new Error(`Asked in spite of the global bypass: ${kindsOf(asked)}`);
        if (!NodeFS.existsSync(NodePath.join(work, "bypassed.txt"))) throw new Error(`The command did not run: ${reply.slice(0, 200)}`);
        return "nothing asked";
      });
    } finally {
      await daemon.stop();
    }
  });
}
