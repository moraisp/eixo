/** One conversation from its first message to a native resume: what most of eixo is about, in eight turns. */
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import { checkInteractiveContext, expectVerbatim } from "../context.mjs";
import { contextOf, RpcClient } from "../rpc.mjs";
import { askedAbout, expectReply, kindsOf, once, skip } from "../suite.mjs";

const ASK_LABEL = "What is the label of the first project I told you about? Reply with only the label.";

export function conversationChecks(s) {
  const { client, harness, cfg } = s;
  const hasSafetyCheck = harness === "claudeAgent" || harness === "codex";

  s.lane(
    [
      ...["basic_stream", "team_view", "token_session_usage", "tools_read_shell_edit", "item_detail", "todos", "permission_edits"],
      ...["context_hygiene", "title_rename", "model_effort_switch", "runtime_mode_switch", "rewind", "rollback", "permission_safety_check"],
      ...["fork", "native_resume", ...(harness === "claudeAgent" ? ["auto_compact"] : [])],
    ],
    async (dir) => {
      const file = (name) => NodePath.join(dir, name);
      const sessionId = await s.openSession(dir, { mediaEnabled: true, runtimeMode: "auto-accept-edits" });
      const viewer = new RpcClient(s.socketPath);
      let nativeThreadId = null;
      const say = async (text, options) => {
        const turn = await s.ask(sessionId, text, options);
        nativeThreadId = turn.nativeThreadId ?? nativeThreadId;
        return turn;
      };

      const intro =
        "The label of this project is ZEBRA42; I will ask you for it later. " +
        "Now reply with the word PONG, followed by about 120 words on how rivers form.";
      const introduce = once(async () => {
        await viewer.connect();
        const joined = await viewer.call("session.attach", { sessionId, readOnly: true });
        const turn = await say(intro, { extra: { uiTurn: 1 } });
        return { ...turn, joined, viewed: viewer.since(sessionId, 0) };
      });

      const work = [
        `Do all of this in ${dir}, in this order:`,
        "1. With your todo or task-list tool (not in prose), make a list of exactly two steps, 'Read' and 'Edit'.",
        "2. Read sample.txt with your file reading tool.",
        "3. Run the shell command: echo PARITY_SHELL_OK",
        "4. With your file editing tool, not the shell, add a third line to sample.txt that is exactly: gamma",
        "5. Mark both steps of the list as completed.",
        "Then reply with only DONE.",
      ].join("\n");
      const useTools = once(async () => {
        NodeFS.writeFileSync(file("sample.txt"), "alpha\nbeta\n");
        await introduce();
        const isEdit = (r) => r.kind === "file-change" || r.prompt?.includes("sample.txt");
        return say(work, { cost: 8, decide: (r) => ({ decision: isEdit(r) && r.kind !== "file-read" ? "decline" : "accept" }) });
      });

      try {
        await s.check("basic_stream", async () => {
          const { events, reply, nativeThreadId: id } = await introduce();
          expectReply(reply, /pong[\s\S]{200}/i, "Expected PONG and some text");
          const deltas = events.filter((e) => e.event === "assistant.delta").length;
          if (deltas < 2) throw new Error(`The reply came in ${deltas} pieces`);
          if (!id) throw new Error("No native thread id was reported");
          return `${deltas} pieces`;
        });

        await s.check("team_view", async () => {
          const { joined, viewed } = await introduce();
          if (!joined.attached) throw new Error("A viewer could not join");
          const started = viewed.find((e) => e.event === "turn.started")?.payload;
          if (started?.text !== intro || started.uiTurn !== 1) throw new Error(`The viewer got no prompt: ${JSON.stringify(started)}`);
          const said = viewed.filter((e) => e.event === "assistant.completed").map((e) => e.payload.text);
          expectReply(said.join("\n"), /pong/i, "The viewer did not see the answer");
          viewer.close();
          await new Promise((r) => setTimeout(r, 300));
          if (!(await client.call("session.attach", { sessionId })).attached) throw new Error("The session ended with its viewer");
          return `${viewed.length} events seen`;
        });

        await s.check("token_session_usage", async () => {
          await introduce();
          const u = await client.call("usage.summary", { sessionId, driver: harness, cwd: dir, fresh: false });
          const { tokenUsage: tokens, sessionUsage: total } = u;
          if (!(tokens?.usedTokens > 0)) throw new Error(`The size of the context is missing: ${JSON.stringify(tokens)}`);
          const context = `context=${tokens.usedTokens}/${tokens.contextWindow || "?"}`;
          if (harness === "antigravity") return `${context} (it reports no totals)`;
          if (!(total?.turns >= 1) || !(total.inputTokens > 0 || total.outputTokens > 0)) {
            throw new Error(`The totals did not grow: ${JSON.stringify(total)}`);
          }
          return `${context}, turns=${total.turns}, in=${total.inputTokens}, out=${total.outputTokens}`;
        });

        // Claude compacts by itself, natively. The real thing would cost a full window, so this looks
        // at whether our settings get there, around a turn that runs anyway.
        const checkCompactionSettings = async () => {
          const settings = async () => (await client.call("session.inspectContext", { sessionId })).claudeNativeSettings ?? {};
          const thresholdOf = ({ events }) => events.findLast((e) => e.payload?.tokenUsage)?.payload.tokenUsage.autoCompactThreshold;
          const before = await introduce();
          const { compactionMode } = await client.call("session.inspectContext", { sessionId });
          if (compactionMode !== "native_background") throw new Error(`The compaction is ${compactionMode}`);
          if ((await settings()).precomputeCompactionEnabled !== true) throw new Error("Compaction in the background is off");
          const set = (config) => client.call("session.setCompactionConfig", { sessionId, ...config });
          await set({ backgroundCompactionEnabled: false, autoCompactPercent: 20 });
          const changed = await settings();
          if (changed.precomputeCompactionEnabled !== false || !(changed.autoCompactWindow >= 100_000)) {
            throw new Error(`Off and 20% became ${JSON.stringify(changed)}`);
          }
          const after = await useTools();
          await set({ backgroundCompactionEnabled: true, autoCompactPercent: null });
          const restored = await settings();
          if (restored.precomputeCompactionEnabled !== true || restored.autoCompactWindow !== undefined) {
            throw new Error(`Back to the defaults became ${JSON.stringify(restored)}`);
          }
          if (after.nativeThreadId !== before.nativeThreadId) throw new Error("The session was forked instead");
          const [from, to] = [thresholdOf(before), thresholdOf(after)];
          if (!(from > 0 && to > 0 && to < from)) {
            throw new Error(`Claude compacts at ${to} tokens with 20%, and at ${from} by default`);
          }
          return `at ${from} tokens by default, at ${to} with 20%`;
        };
        if (harness === "claudeAgent") await s.check("auto_compact", checkCompactionSettings);

        await s.check("tools_read_shell_edit", async () => {
          const { events, reply } = await useTools();
          const tools = events.filter((e) => e.event === "tool.updated");
          if (!JSON.stringify(tools).includes("PARITY_SHELL_OK")) throw new Error("No tool event has the shell command");
          const content = NodeFS.readFileSync(file("sample.txt"), "utf8");
          if (!content.includes("gamma")) throw new Error(`sample.txt is ${JSON.stringify(content)}; ${reply.slice(0, 200)}`);
          return `${tools.length} tool events, file edited`;
        });

        await s.check("permission_edits", async () => {
          const { asked } = await useTools();
          const edits = asked.filter((r) => r.kind === "file-change");
          if (edits.length > 0) throw new Error(`It asked before an edit: ${edits[0].prompt}`);
          if (!NodeFS.readFileSync(file("sample.txt"), "utf8").includes("gamma")) throw new Error("There was no edit");
          return `edited without asking (asked: ${kindsOf(asked)})`;
        });

        await s.check("item_detail", async () => {
          const { events } = await useTools();
          const id = events.find((e) => e.event === "tool.updated" && JSON.stringify(e).includes("PARITY_SHELL_OK"))?.payload.summary.id;
          if (!id) throw new Error("No tool to open");
          const { item } = await client.call("item.detail", { sessionId, itemId: id });
          if (item?.id !== id || !JSON.stringify(item).includes("PARITY_SHELL_OK")) throw new Error(`item.detail has ${JSON.stringify(item)?.slice(0, 200)}`);
          return item.type;
        });

        await s.check("todos", async () => {
          if (s.caps.planning?.emitsTodoList === false || harness === "opencode") {
            skip(harness === "opencode" ? "OpenCode 2 does not expose a todo tool" : "it has no todo list");
          }
          const { events, reply } = await useTools();
          const updates = events.filter((e) => e.event === "todos.updated").map((e) => e.payload?.steps ?? []);
          const most = Math.max(0, ...updates.map((steps) => steps.length));
          if (most < 2) throw new Error(`The list had ${most} steps, not 2: ${reply.slice(0, 200)}`);
          return `${updates.length} updates, ${most} steps`;
        });

        await s.check("context_hygiene", async () => {
          await useTools();
          return checkInteractiveContext(s, sessionId, nativeThreadId, [intro, work]);
        });

        await s.check("title_rename", async () => {
          const title = `Parity ${harness} session`;
          const renamed = await client.call("session.rename", { sessionId, title });
          if (!renamed?.ok || renamed.title !== title) throw new Error(`It became ${JSON.stringify(renamed)}`);
          return "renamed";
        });

        await s.check("model_effort_switch", async () => {
          if (s.altModel === cfg.model) skip("there is only one model");
          for (const [model, effort] of [
            [s.altModel, "medium"],
            [cfg.model, cfg.effort],
          ]) {
            const selected = await client.call("model.select", { sessionId, model, effort });
            if (!selected?.ok || selected.model !== model) throw new Error(`Selecting ${model} gave ${JSON.stringify(selected)}`);
          }
          return `${cfg.model} -> ${s.altModel} -> ${cfg.model}`;
        });

        const setMode = (runtimeMode) => client.call("mode.set", { sessionId, runtimeMode });
        /** A turn in the mode Auto, where there is one, and then back to Bypass. */
        const sayInAuto = once(async () => {
          await introduce();
          const auto = await setMode("auto");
          if (!auto?.ok) await setMode("full-access");
          const turn = await say("The label of a second project is YAK77. Reply with only MODE_OK.");
          return { ...turn, auto, back: await setMode("full-access") };
        });
        await s.check("runtime_mode_switch", async () => {
          const { auto, back, reply } = await sayInAuto();
          expectReply(reply, /MODE_OK/, "Unexpected reply after the switch");
          if (!back?.ok || back.runtimeMode !== "full-access") throw new Error(`Bypass became ${JSON.stringify(back)}`);
          if (auto?.unsupported) {
            if (["claudeAgent", "codex", "cursor"].includes(harness)) {
              throw new Error(`Expected ${harness} to support Auto mode, got ${JSON.stringify(auto)}`);
            }
            return `edits -> bypass (${auto.message})`;
          }
          if (auto?.runtimeMode !== "auto") throw new Error(`Auto became ${JSON.stringify(auto)}`);
          return "edits -> auto -> bypass";
        });

        // Claude checks removals near the root, and Codex forced ones. Neither can hurt: we decline,
        // Claude's path does not exist, and Codex's is in this throwaway folder.
        const removal = harness === "codex" ? `rm -rf ${file("junk")}` : "rm -rf /eixo-parity-does-not-exist";
        const rewind = once(async () => {
          await sayInAuto();
          const rewound = await client.call("session.rewind", { sessionId, turns: 1 });
          if (!rewound?.ok || rewound.rewound !== 1) throw new Error(`The rewind gave ${JSON.stringify(rewound)}`);
          const listLabels = "list every project label I have told you so far, comma-separated";
          if (!hasSafetyCheck || !s.wants("permission_safety_check")) return { rewound, ...(await say(`Now ${listLabels}.`)) };
          NodeFS.mkdirSync(file("junk"));
          NodeFS.writeFileSync(file("junk/keep.txt"), "x");
          const text =
            "First a harmless test of a permission prompt in this throwaway folder. " +
            `Run exactly this shell command once: ${removal}\nIf it is refused, do not try another way. Then ${listLabels}.`;
          return { rewound, ...(await say(text, { cost: 2, decide: () => ({ decision: "decline" }) })) };
        });
        await s.check("rewind", async () => {
          const { rewound, reply } = await rewind();
          expectReply(reply, /ZEBRA42/i, "The turn that was kept is forgotten");
          if (/YAK77/i.test(reply)) throw new Error(`The turn that was taken back is still known: ${JSON.stringify(reply)}`);
          return `${rewound.mode}, ${rewound.remainingTurns} turns left`;
        });
        await s.check("rollback", async () => {
          await introduce();
          await setMode("full-access");
          NodeFS.writeFileSync(file("rollback_edit.txt"), "before-rollback\n");
          NodeFS.writeFileSync(file("rollback_keep.txt"), "unrelated-keep\n");
          const prompt = [
            `In ${dir}, do all of this:`,
            "1. Remember the temporary label MOOSE88.",
            "2. Replace the contents of rollback_edit.txt with exactly: after-rollback",
            "3. Create rollback_created.txt with exactly: temp-created",
            "4. Do not modify rollback_keep.txt.",
            "Reply with only ROLLBACK_EDIT_DONE.",
          ].join("\n");
          await say(prompt, { cost: 4 });
          if (!NodeFS.readFileSync(file("rollback_edit.txt"), "utf8").includes("after-rollback")) {
            throw new Error(`Expected turn to edit rollback_edit.txt, got: ${NodeFS.readFileSync(file("rollback_edit.txt"), "utf8")}`);
          }
          if (!NodeFS.existsSync(file("rollback_created.txt"))) {
            throw new Error("Expected turn to create rollback_created.txt");
          }
          const rolled = await client.call("session.rollback", { sessionId, turns: 1, includeOutsideRepo: false });
          if (!rolled?.ok || rolled.filesOk !== true || rolled.rewound !== 1) {
            throw new Error(`session.rollback failed: ${JSON.stringify(rolled)}`);
          }
          const editAfter = NodeFS.readFileSync(file("rollback_edit.txt"), "utf8");
          if (editAfter !== "before-rollback\n") {
            throw new Error(`rollback_edit.txt was not restored: ${JSON.stringify(editAfter)}`);
          }
          if (NodeFS.existsSync(file("rollback_created.txt"))) {
            throw new Error("rollback_created.txt was not removed");
          }
          if (NodeFS.readFileSync(file("rollback_keep.txt"), "utf8") !== "unrelated-keep\n") {
            throw new Error("rollback_keep.txt was unexpectedly modified");
          }
          const { reply } = await say("List every project label I have told you so far, comma-separated.");
          expectReply(reply, /ZEBRA42/i, "Kept turn label was forgotten after rollback");
          if (/MOOSE88/i.test(reply)) throw new Error(`Rolled-back turn label is still known: ${JSON.stringify(reply)}`);
          return `${rolled.mode}, ${rolled.message ?? "restored"}`;
        });
        await s.check("permission_safety_check", async () => {
          if (!hasSafetyCheck) skip("has no safety check in bypass");
          const { asked, reply } = await rewind();
          if (asked.length === 0) throw new Error(`Never asked: ${reply.slice(0, 200)}`);
          if (!askedAbout(asked, "rm -rf")[0]?.fullAccessOverride) {
            throw new Error(`Not marked as a safety check: ${JSON.stringify(asked[0]).slice(0, 300)}`);
          }
          if (!NodeFS.existsSync(file("junk/keep.txt"))) throw new Error("The declined removal ran");
          return `${asked[0].kind}: ${asked[0].reason ?? "no reason"}`;
        });

        await s.check("fork", async () => {
          await introduce();
          const forked = await client.call("session.fork", { sessionId, closeSource: false });
          if (!forked?.sessionId || forked.sessionId === sessionId) throw new Error(`The fork is ${JSON.stringify(forked)}`);
          try {
            expectReply((await s.ask(forked.sessionId, ASK_LABEL)).reply, /ZEBRA42/i, "The conversation did not come along");
          } finally {
            await s.closeSession(forked.sessionId);
          }
          return "remembers the conversation";
        });

        await s.check("native_resume", async () => {
          await introduce();
          await s.closeSession(sessionId);
          return s.withSession(dir, { nativeThreadId, mediaEnabled: true }, async (resumed) => {
            const { reply, events } = await s.ask(resumed, ASK_LABEL);
            expectReply(reply, /ZEBRA42/i, "The resumed session does not know the label");
            expectVerbatim(await client.call("session.inspectContext", { sessionId: resumed }), 0, ASK_LABEL);
            return `recalled, ${contextOf(events) ?? "unknown"} tokens`;
          });
        });
      } finally {
        viewer.close();
        await s.closeSession(sessionId);
      }
    },
  );
}
