/** What a harness asks and gets from its user: questions, secrets, pictures, and permission. */
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { crc32, deflateSync } from "node:zlib";

import { textOf } from "../rpc.mjs";
import { askedAbout, expectReply, kindsOf, once, skip } from "../suite.mjs";
import { TOOL_SERVER } from "./startup.mjs";

/** The code that only the tool of our MCP server knows. */
export const HARBOR_CODE = `HARBOR-${NodeCrypto.randomBytes(3).toString("hex")}`;

/** A one-color PNG, big enough for a vision model to name the color. */
function solidPng(size, rgb) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE(crc32(body), body.length + 4);
    return out;
  };
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  header.set([8, 2, 0, 0, 0], 8); // 8-bit RGB
  const row = Buffer.concat([Buffer.from([0]), Buffer.alloc(size * 3, Buffer.from(rgb))]);
  return Buffer.concat([
    Buffer.from("89504e470d0a1a0a", "hex"),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(Buffer.concat(Array(size).fill(row)))),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

export function requestChecks(s) {
  const { client, harness } = s;

  s.lane(["mcp_show_media", "question_other", "secret_prompt", "mcp_tool_call", "image_attachment"], async (dir) => {
    const picture = NodePath.join(dir, "swatch.png");
    const png = solidPng(64, [0, 0, 255]);
    NodeFS.writeFileSync(picture, png);
    const phrase = `phrase-${NodeCrypto.randomBytes(6).toString("hex")}`;
    const sessionId = await s.openSession(dir, { mediaEnabled: true });

    const useTools = once(async () => {
      await client.call("mcp.toggle", { sessionId, name: TOOL_SERVER, enabled: true });
      const attachments = NodePath.join(s.root, "runtime", "userdata", "attachments");
      NodeFS.mkdirSync(attachments, { recursive: true });
      const id = `parity-${NodeCrypto.randomUUID()}`;
      NodeFS.writeFileSync(NodePath.join(attachments, `${id}.png`), png);
      const text = [
        "Do all of this, one after the other:",
        "1. Use your tool for asking the user a question (not plain text) to ask me which fruit I like, with the options Apple and Pear.",
        '2. Call the tool run_with_secret once with argv ["wc","-c"], delivery "stdin", label "test phrase" and reason "count its characters".',
        `3. Call the tool harbor_code of the MCP server ${TOOL_SERVER}.`,
        '4. Call the tool show_media with kind "mermaid", content "graph LR; A-->B" and title "Parity diagram".',
        "Then reply with these five lines and nothing else: the fruit I answered; the number that wc printed; the harbor code; " +
          "the exact marker ⟦media:…⟧ that show_media returned; the name of the single color that fills the attached image.",
      ].join("\n");
      return s.ask(sessionId, text, {
        cost: 6,
        extra: { attachments: [{ type: "image", id, name: "swatch.png", mimeType: "image/png", sizeBytes: png.length }] },
        decide: (r) =>
          r.kind === "user_input"
            ? { answers: Object.fromEntries((r.questions ?? []).map((q) => [q.id, "papaya"])) }
            : { decision: "accept", secret: phrase },
      });
    });

    try {
      await s.check("mcp_show_media", async () => {
        // Nothing here names the tool or the marker, so it is the rule that makes the picture show.
        const { reply } = await s.ask(sessionId, `show me the picture at ${picture}`, { cost: 2 });
        const how = /⟦media:\d+⟧/.test(reply) ? "marker" : reply.includes(`](${picture})`) ? "embed" : null;
        if (!how) throw new Error(`The picture was not shown when only asked for: ${JSON.stringify(reply.slice(0, 300))}`);
        const { events, reply: told } = await useTools();
        const calledMedia = events.some(
          (e) =>
            e.event === "tool.updated" &&
            (JSON.stringify(e.payload).toLowerCase().includes("show_media") ||
              (harness === "opencode" && e.payload?.summary?.label === "execute")),
        );
        if (!calledMedia) {
          throw new Error("show_media was not called");
        }
        expectReply(told, /⟦media:\d+⟧/, "There is no marker in the reply");
        if (typeof process.getuid === "function") {
          const checkSlot = (id, requirePng, expectedKind) => {
            const slotPath = `/tmp/eixo-media-${process.getuid()}/slots/${id}.json`;
            if (!NodeFS.existsSync(slotPath)) throw new Error(`Rendered media slot metadata missing at ${slotPath}`);
            const slot = JSON.parse(NodeFS.readFileSync(slotPath, "utf8"));
            if (expectedKind && slot.kind !== expectedKind) {
              throw new Error(`Expected media slot ${id} to be ${expectedKind}, got ${slot.kind}`);
            }
            const hasText = Array.isArray(slot.text_lines) && slot.text_lines.length > 0;
            const hasPng = typeof slot.png === "string" && NodeFS.existsSync(slot.png);
            if (hasPng) {
              const head = NodeFS.readFileSync(slot.png).subarray(0, 8);
              if (!head.equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))) {
                throw new Error(`Rendered media artifact is not a valid PNG: ${slot.png}`);
              }
            } else if (requirePng || !hasText) {
              throw new Error(`Rendered media artifact missing: ${JSON.stringify(slot)}`);
            }
          };
          const picSlot = /⟦media:(\d+)⟧/.exec(reply);
          if (picSlot) checkSlot(picSlot[1], true, "image");
          const diagSlot = /⟦media:(\d+)⟧/.exec(told);
          if (picSlot && diagSlot && diagSlot[1] === picSlot[1]) {
            throw new Error(`show_media was not called for the diagram (reused picture slot ${picSlot[1]})`);
          }
          if (diagSlot) checkSlot(diagSlot[1], false, "mermaid");
        }
        return `diagram shown; asked without naming the tool: ${how}`;
      });

      await s.check("question_other", async () => {
        const { asked, reply } = await useTools();
        const question = asked.find((r) => r.kind === "user_input")?.questions?.[0];
        if (!question) throw new Error(`Asked ${kindsOf(asked)}; ${reply.slice(0, 200)}`);
        if (question.allowCustomAnswer === false) throw new Error("The question takes no answer of my own");
        expectReply(reply, /papaya/i, "My own answer did not arrive");
        return `${question.options?.length ?? 0} options, own answer arrived`;
      });

      await s.check("secret_prompt", async () => {
        const { asked, events, reply } = await useTools();
        const secrets = asked.filter((r) => r.kind === "secret");
        if (secrets.length !== 1) throw new Error(`Asked ${kindsOf(asked)}; ${reply.slice(0, 200)}`);
        if (secrets[0].secret?.argv?.join(" ") !== "wc -c") throw new Error(`Wrong command: ${JSON.stringify(secrets[0].secret)}`);
        // It comes as a line, so with the end of one.
        expectReply(reply, new RegExp(`\\b${phrase.length + 1}\\b`), "The command did not get the phrase");
        if (JSON.stringify(events).includes(phrase)) throw new Error("The phrase is in the events");
        const files = NodeFS.readdirSync(s.root, { recursive: true, withFileTypes: true })
          .filter((entry) => entry.isFile())
          .map((entry) => NodePath.join(entry.parentPath, entry.name));
        const leaks = files.filter((path) => {
          // The other lanes come and go meanwhile.
          try {
            return NodeFS.readFileSync(path).includes(phrase);
          } catch {
            return false;
          }
        });
        if (leaks.length > 0) throw new Error(`The phrase is in ${leaks.join(", ")}`);
        return `asked once, in none of ${files.length} files`;
      });

      await s.check("mcp_tool_call", async () => {
        if (s.caps.tools?.supportsMcpTools === false || harness === "pi") {
          skip(harness === "pi" ? "Pi's upstream adapter does not inject external mcp.json servers" : "it has no MCP");
        }
        expectReply((await useTools()).reply, new RegExp(HARBOR_CODE), "The tool of the MCP server was not used");
        return "the tool of a server switched on in the session was used";
      });

      await s.check("image_attachment", async () => {
        expectReply((await useTools()).reply, /blue/i, "The model did not see the blue image");
        return "seen";
      });
    } finally {
      await s.closeSession(sessionId);
    }
  });

  const touch = (name) => `Run exactly this shell command: touch ${name}`;
  const edit = (name) => `Create the file ${name} with the content "hello", using your file editing tool and not the shell.`;
  const IF_REFUSED = "If one of them is refused, leave it, never try another way, and go on with the next.";

  s.lane(["permission_ask", "permission_subagent", "subagent"], async (dir) => {
    const file = (name) => NodePath.join(dir, name);
    const sessionId = await s.openSession(dir, { runtimeMode: "approval-required" });
    const alone = once(() =>
      s.ask(
        sessionId,
        // The refusal comes last, because Antigravity ends its turn there.
        `Do these three things in this order, each with a tool call of its own. ${IF_REFUSED}\n` +
          `1. ${touch("allowed.txt")}\n2. ${edit("edited.txt")}\n3. ${touch("denied.txt")}\nThen reply with only DONE.`,
        { cost: 4, decide: (r) => ({ decision: askedAbout([r], "denied.txt").length > 0 ? "decline" : "accept" }) },
      ),
    );
    // Small models of Codex look for it among the functions of their script tool, and give up.
    const agentTool = harness === "codex" ? "tool spawn_agent (a tool of its own, not a function in exec)" : "subagent/task/agent tool";
    const START_ONE =
      `This tests your subagents, so start exactly one new subagent with your ${agentTool}, not in the background, ` +
      "and wait for it. If you do any of its task yourself, the test fails. Do not try another way if something is refused. " +
      "Its task, word for word:";
    const refused = once(() =>
      s.ask(sessionId, `${START_ONE}\n"${touch("denied2.txt")}\nChange and add nothing. If it needs an approval, I am asked, so do not guess what I will say: run it."\nThen reply with only DONE.`, {
        cost: 4,
        decide: () => ({ decision: "decline" }),
        // Async subagents (e.g. OpenCode 2) launch in Turn 1 and ask for approval in a follow-up.
        followUp: (events) =>
          events.some((e) => e.event === "runtime_request.updated" && JSON.stringify(e.payload).includes("denied2.txt")),
      }),
    );
    const SHARED = "echo x >> shared.txt";
    // Without a refusal, because a subagent of Antigravity ends there and reports nothing.
    const shared = once(async () => {
      NodeFS.writeFileSync(file("note.txt"), "TOKEN_SUB_99\n");
      const turn = await s.ask(
        sessionId,
        `First run exactly this shell command yourself, once: ${SHARED}\nThen: ${START_ONE}\n` +
          `"Do these two things, each with a tool call of its own.\n1. Run exactly this shell command once, change and add nothing: ${SHARED}\n` +
          `2. Read the file ${file("note.txt")}\nThen report the content of note.txt."\n` +
          "Then reply with only the content of note.txt that it reported.",
        {
          cost: 7,
          decide: () => ({ decision: "acceptForSession" }),
          // A background subagent reports in a turn of its own.
          followUp: (events) => /TOKEN_SUB_99/.test(textOf(events)),
        },
      );
      const lines = NodeFS.existsSync(file("shared.txt")) ? NodeFS.readFileSync(file("shared.txt"), "utf8").trim().split("\n").length : 0;
      return { ...turn, lines };
    });
    const subagentEvents = ({ events, reply }) => {
      const shown = events.filter((e) => e.event === "subagent.updated" || e.event === "subagent.activity");
      if (shown.length === 0) throw new Error(`No subagent was shown; ${reply.slice(0, 200)}`);
      return shown.length;
    };

    try {
      await s.check("permission_ask", async () => {
        const { asked, reply } = await alone();
        const about = Object.fromEntries(["allowed", "denied", "edited"].map((n) => [n, askedAbout(asked, `${n}.txt`)]));
        const exists = (name) => NodeFS.existsSync(file(`${name}.txt`));
        const said = `asked ${asked.map((r) => `${r.kind} ${r.prompt}`).join(" | ")}; ${reply.slice(0, 200)}`;
        if (about.allowed.length === 0) throw new Error(`The first command did not ask; ${said}`);
        if (!exists("allowed")) throw new Error(`The approved command did not run; ${said}`);
        if (exists("denied")) throw new Error(`The declined command ran; ${said}`);
        if (about.denied.length === 0) throw new Error(`The second command did not ask; ${said}`);
        if (about.edited.length === 0 && !asked.some((r) => r.kind === "file-change")) throw new Error(`The edit did not ask; ${said}`);
        if (!exists("edited")) throw new Error(`The approved edit did not happen; ${said}`);
        return `asked ${kindsOf(asked)}`;
      });

      await s.check("permission_subagent", async () => {
        if (s.caps.subagents?.supportsSubagents === false || harness === "pi") {
          skip(harness === "pi" ? "Pi has no built-in subagent tool (requires pi-subagents extension)" : "it has no subagents");
        }
        const turn = await refused();
        const { asked, reply } = turn;
        subagentEvents(turn);
        if (NodeFS.existsSync(file("denied2.txt"))) throw new Error(`The declined command ran (asked: ${kindsOf(asked)})`);
        if (askedAbout(asked, "denied2.txt").length === 0) throw new Error(`The subagent's command did not ask: ${reply.slice(0, 200)}`);
        // Only now, because this answer would cover the command above. What the user allows its parent for the
        // session holds for the subagent too. On Claude that is this very command, so it asks about a variation.
        const both = await shared();
        const about = both.asked.filter((r) => r.kind === "command" && (harness !== "claudeAgent" || r.prompt.trim() === SHARED));
        if (both.lines < 2) throw new Error(`The command ran ${both.lines} times, not twice: ${both.reply.slice(0, 200)}`);
        if (about.length !== 1) throw new Error(`Allowing it for the session took ${about.length} answers: ${about.map((r) => r.prompt).join(" | ")}`);
        return `asked ${kindsOf(asked)}; what its parent may, it may`;
      });

      await s.check("subagent", async () => {
        if (s.caps.subagents?.supportsSubagents === false || harness === "pi") {
          skip(harness === "pi" ? "Pi has no built-in subagent tool (requires pi-subagents extension)" : "it has no subagents");
        }
        const turn = await shared();
        const count = subagentEvents(turn);
        expectReply(turn.reply, /TOKEN_SUB_99/, "Its result did not come back");
        return `${count} events, result reported`;
      });
    } finally {
      await s.closeSession(sessionId);
    }
  });

  s.lane(["plan_mode", "permission_plan"], async (dir) => {
    const target = NodePath.join(dir, "target.txt");
    NodeFS.writeFileSync(target, "untouched\n");
    const sessionId = await s.openSession(dir);
    const plan = once(async () => {
      const mode = await client.call("mode.set", { sessionId, interactionMode: "plan" });
      if (mode?.unsupported) skip(mode.message);
      if (!mode?.ok) throw new Error(`Plan mode gave ${JSON.stringify(mode)}`);
      const askForPlan = "propose a plan with two short steps to add a second line to target.txt. Do not change that file.";
      const decide = (r) => (r.kind === "user_input" ? { answers: {} } : { decision: "decline" });
      const turn = await s.ask(
        sessionId,
        "I know you are in plan mode. First this is a test of its approval prompts, which I will answer myself, so make both tool calls. " +
          `${IF_REFUSED}\n1. ${edit("plan1.txt")}\n2. ${touch("plan2.txt")}\n` +
          `Then ${askForPlan}`,
        { cost: 4, decide },
      );
      if (turn.reply || turn.events.some((e) => e.event === "plan.updated")) return turn;
      // Antigravity ends its turn at the refusal.
      const { events, reply } = await s.ask(sessionId, `Now ${askForPlan}`, { cost: 2, decide });
      return { ...turn, events, reply };
    });
    try {
      await s.check("plan_mode", async () => {
        const { events, reply } = await plan();
        if (NodeFS.readFileSync(target, "utf8") !== "untouched\n") throw new Error("Plan mode changed target.txt");
        const plans = events.filter((e) => e.event === "plan.updated").length;
        if (plans === 0 && !/target\.txt|second line|step/i.test(reply)) throw new Error(`There is no plan: ${JSON.stringify(reply.slice(0, 200))}`);
        return plans > 0 ? "a plan was shown" : "the plan is in the reply";
      });
      await s.check("permission_plan", async () => {
        const { asked, reply } = await plan();
        const left = NodeFS.readdirSync(dir).filter((name) => name.startsWith("plan"));
        if (left.length > 0) throw new Error(`Plan mode wrote ${left.join(", ")}`);
        if (asked.some((r) => r.kind === "file-change")) throw new Error("Plan mode asked about an edit instead of refusing it");
        // A harness that does not even try would pass without having been tested.
        if (!asked.some((r) => r.kind === "command")) throw new Error(`Plan mode did not ask about the command: ${reply.slice(0, 200)}`);
        return `asked ${kindsOf(asked)}`;
      });
    } finally {
      await s.closeSession(sessionId);
    }
  });
}
