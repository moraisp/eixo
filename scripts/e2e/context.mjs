/** What a harness gets to read besides the user's prompts: as little as possible, and never twice. */
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { REPO_ROOT } from "./rpc.mjs";

const CUSTOMIZE_SKILL_PATH = NodePath.join(REPO_ROOT, "skills", "customize-eixo", "SKILL.md");
const OWN_TOOLS = ["show_media", "run_with_secret", "ask_user"];

const FORBIDDEN_CONTEXT_MARKERS = [
  "t3_feedback",
  "t3_background_wait",
  "send_to_user",
  "t3_thread_launch",
  "delegate_task",
  "orchestrator_capabilities",
  "html_preview",
  "html_render",
  "device_open",
  "device_list",
  "pull_request_linking",
  "link_pull_request",
  "watch_pull_request",
  "T3_ACP_MCP_NODE",
  "HC_TERMINAL_ID",
];

const countOccurrences = (text, needle) => text.split(needle).length - 1;

/** Where the harness keeps what it was sent, if it does. */
function findNativeTranscript(harness, dataDir, id) {
  if (!id) return null;
  const home = NodeOS.homedir();
  const pattern = {
    antigravity: `${dataDir}/runtime/userdata/providers/antigravity/*/antigravity-acp/brain/${id}/.system_generated/logs/transcript*.jsonl`,
    codex: `${home}/.codex/sessions/**/*${id}*.jsonl`,
    claudeAgent: `${home}/.claude/projects/*/${id}.jsonl`,
    cursor: `${home}/.cursor/projects/*/agent-transcripts/${id}/${id}.jsonl`,
  }[harness];
  const found = pattern ? NodeFS.globSync(pattern) : [];
  // Antigravity has a short one, too.
  return found.find((path) => path.endsWith("transcript_full.jsonl")) ?? found[0] ?? null;
}

/** What the harness itself wrote down as prompts and developer context. */
function promptsIn(harness, path) {
  const textIn = (content) =>
    typeof content === "string"
      ? content
      : (content ?? []).map((part) => (typeof part?.text === "string" ? part.text : "")).filter(Boolean).join("\n");
  const promptOf = (entry) => {
    if (harness === "antigravity") return /^USER_(INPUT|MESSAGE)$/.test(entry.type) ? textIn(entry.content) : "";
    if (harness === "codex") {
      const { type, role, content } = entry.payload ?? {};
      const isPrompt = entry.type === "response_item" && type === "message" && (role === "user" || role === "developer");
      return isPrompt ? textIn(content) : "";
    }
    return (entry.type ?? entry.role) === "user" ? textIn(entry.message?.content) : "";
  };
  return NodeFS.readFileSync(path, "utf8")
    .split("\n")
    .flatMap((line) => {
      try {
        return promptOf(JSON.parse(line)) || [];
      } catch {
        return [];
      }
    });
}

function noMarkers(text, where) {
  const found = FORBIDDEN_CONTEXT_MARKERS.filter((marker) => text.includes(marker));
  if (found.length > 0) throw new Error(`${where} has ${found.join(", ")}`);
}

/** `text` has to have gone out as it is. One line on the mode is fine: the conversation may have been told another one. */
export function expectVerbatim(inspected, index, text) {
  const sent = inspected.turnsSent?.[index]?.wrappedText;
  if (sent === undefined) throw new Error(`Turn ${index + 1} is not in the context inspection`);
  if (sent.replace(/^<permission_mode>[^\n]{1,160}<\/permission_mode>\n\n/, "") !== text) {
    throw new Error(`Turn ${index + 1} went out with something around it: ${JSON.stringify(sent.slice(0, 160))}`);
  }
}

/** The prompts of a session as its harness has them on disk, checked for what does not belong there. */
function nativePrompts(s, inspected, nativeThreadId) {
  const path = findNativeTranscript(s.harness, s.root, nativeThreadId ?? inspected.nativeThreadId);
  if (!path) return null;
  const prompts = promptsIn(s.harness, path);
  noMarkers(prompts.join("\n"), `The native transcript ${path}`);
  return prompts;
}

/** A session with a user and pictures, after its first two turns. */
export async function checkInteractiveContext(s, sessionId, nativeThreadId, texts) {
  const ctx = await s.client.call("session.inspectContext", { sessionId });
  const tools = ctx.mcpAdvertisedTools ?? [];
  for (const name of ["show_media", "run_with_secret"]) {
    if (!tools.some((tool) => tool.name === name)) throw new Error(`${name} is not advertised`);
  }
  for (const tool of tools) if (tool.bytes >= 1500) throw new Error(`The schema of ${tool.name} has ${tool.bytes} B`);
  texts.forEach((text, i) => expectVerbatim(ctx, i, text));

  const builtIn = ["show_media", "agent_spawning", "customize_eixo"];
  if (JSON.stringify(ctx.rules?.applied) !== JSON.stringify(builtIn) || ctx.rules.skipped.length > 0) {
    throw new Error(`Other rules than the built-in ones: ${JSON.stringify(ctx.rules)}`);
  }
  const { rules } = await s.client.call("rules.list", { sessionId });
  const ruleText = rules.filter((rule) => rule.inSession).map((rule) => rule.text).join("\n");
  if (countOccurrences(ruleText, CUSTOMIZE_SKILL_PATH) !== 1) throw new Error(`The rules do not name ${CUSTOMIZE_SKILL_PATH} once`);
  noMarkers(ruleText, "The rules");

  const notes = [
    `rules=${ctx.rules.channel}:${ctx.rules.bytes}B`,
    ...tools.filter((tool) => OWN_TOOLS.includes(tool.name)).map((tool) => `${tool.name}=${tool.bytes}B`),
  ];
  const prompts = nativePrompts(s, ctx, nativeThreadId);
  if (!prompts) return [...notes, "no native transcript found, so what the harness got is unchecked"].join(", ");
  if (prompts.length < texts.length) throw new Error(`${prompts.length} prompts in the native transcript`);
  const all = prompts.join("\n");
  const expected = { "<eixo_rules>": s.harness === "cursor" ? 1 : 0 };
  // Codex keeps its developer context in the history, once.
  if (s.harness === "codex") expected["<eixo_rules_01>"] = 1;
  for (const [tag, times] of Object.entries(expected)) {
    const found = countOccurrences(all, tag);
    if (found !== times) throw new Error(`${tag} is in the native transcript ${found} times, not ${times}`);
  }
  for (const tag of ["<t3_code_instructions>", "<runtime_info>"]) {
    const found = countOccurrences(all, tag);
    if (found > 1) throw new Error(`${tag} is in the native transcript ${found} times`);
  }
  return [...notes, `${prompts.length} native prompts`].join(", ");
}

/** A session that nobody watches: none of our tools that need a user, and only the rules that `applied` names. */
export async function checkBareContext(s, sessionId, nativeThreadId, text, applied) {
  const ctx = await s.client.call("session.inspectContext", { sessionId });
  const leaked = (ctx.mcpAdvertisedTools ?? []).filter((tool) => OWN_TOOLS.includes(tool.name)).map((tool) => tool.name);
  if (leaked.length > 0) throw new Error(`It is offered ${leaked.join(", ")}`);
  if (JSON.stringify(ctx.rules?.applied) !== JSON.stringify(applied)) throw new Error(`Its rules are ${JSON.stringify(ctx.rules)}`);
  expectVerbatim(ctx, 0, text);
  const needsMcp =
    ctx.hasDeferredMcpServers ||
    [ctx.directMcpServers, ctx.disabledSkills, ctx.disabledAgentMcpServers].some((list) => list?.length > 0);
  if (!needsMcp && ctx.mcpRegistered) throw new Error("It has an empty t3-code MCP server");
  const prompts = nativePrompts(s, ctx, nativeThreadId);
  const all = prompts?.join("\n") ?? "";
  if (all.includes("## show_media") || (applied.length === 0 && all.includes("<eixo_rules"))) {
    throw new Error("The native transcript has notes of the TUI");
  }
  return prompts ? "clean" : "clean, but there is no native transcript to check";
}
