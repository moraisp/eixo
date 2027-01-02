import type { ProviderInteractionMode } from "@t3tools/contracts";
import type { McpToolExposureMode } from "@t3tools/provider-core/server/mcpSession";

export interface T3CodeOrchestrationOptions {
  readonly themeRouting?: boolean;
  readonly widgetRouting?: boolean;
}

/**
 * eixo does not expose the upstream desktop app's orchestration, thread, theme, browser, device,
 * secret, or schedule MCP tools. Only `show_media` (and user-configured deferred stdio MCP
 * servers via `tool_search`/`tool_call`) are served by eixo's MCP bridge, and those tools
 * carry their own descriptions. When to use `show_media` is one of the rules in `ruleManager.ts`.
 */
export const t3CodeOrchestrationSections = (
  _nativeSubagents = true,
  _options: T3CodeOrchestrationOptions = {},
): ReadonlyArray<string> => [];

export const t3CodeOrchestrationInstructions = (_options: T3CodeOrchestrationOptions = {}) => "";

export const T3_CODE_ORCHESTRATION_INSTRUCTIONS = "";
export const T3_CODE_BROWSER_TOOL_INSTRUCTIONS = "";
export const T3_CODE_DEVICE_TOOL_INSTRUCTIONS = "";
export const T3_CODE_DEVICE_TOOL_INSTRUCTIONS_WITH_TOOL_SEARCH = "";

const EIXO_DEFAULT_MODE_INSTRUCTIONS = `## Interaction mode: Default

Prefer making reasonable assumptions and carrying out the user's request. Ask a concise question only when a missing user decision would materially change the result. Treat this mode as active until a different interaction-mode instruction is provided.`;

const EIXO_PLAN_MODE_INSTRUCTIONS = `## Interaction mode: Plan

Investigate with read-only actions and do not edit files or otherwise execute the implementation. Resolve discoverable facts before asking questions. When the requirements are decision complete, return a concrete implementation plan and do not start implementing it. Treat this mode as active until a different interaction-mode instruction is provided.`;

export interface T3AcpInstructionState {
  readonly interactionMode: ProviderInteractionMode;
  readonly hasT3Mcp: boolean;
  readonly hasDeviceTools: boolean;
  readonly hasBrowserTools: boolean;
  readonly toolExposure?: McpToolExposureMode | undefined;
}

/** ACP lacks system/developer fields; inject only the active interaction mode on first prompt or mode change. */
export function t3AcpPromptWithInstructions(input: {
  readonly prompt: string;
  readonly state: T3AcpInstructionState;
  readonly previousState?: T3AcpInstructionState;
}): string {
  if (input.previousState?.interactionMode === input.state.interactionMode) {
    return input.prompt;
  }
  const modeInstructions =
    input.state.interactionMode === "plan"
      ? EIXO_PLAN_MODE_INSTRUCTIONS
      : EIXO_DEFAULT_MODE_INSTRUCTIONS;
  return `<eixo_instructions>\n${modeInstructions}\n</eixo_instructions>\n\n<user_request>\n${input.prompt}\n</user_request>`;
}

const T3_PROMPT_START = /^<(?:eixo|t3_code)(?:_orchestration)?_instructions>/;
const EIXO_TEAM_ROLE_RE = /^<eixo_team_role>[\s\S]*?<\/eixo_team_role>\s*/;
const T3_PROMPT_INSTRUCTIONS_ENVELOPE =
  /^<(?:eixo|t3_code)(?:_orchestration)?_instructions>[\s\S]*?<\/(?:eixo|t3_code)(?:_orchestration)?_instructions>\s*<user_request>(?:\r?\n([\s\S]*)\r?\n|([\s\S]*))<\/user_request>(?=\s*$|\s*<runtime_info>)/;
const T3_RUNTIME_STARTS = [
  "<runtime_info>In case you're asked: you are running in eixo",
  "<runtime_info>In case you're asked: you are running in T3 Code",
] as const;

const LEGACY_FEEDBACK_LINES = [
  "Use `t3_feedback` only when the user asks you to send T3 feedback.",
  "`t3_feedback` reports are wanted and cheap. Send one, then continue, when a T3 tool or `t3` command fails or gives a wrong result, the user corrects how you use T3 Code, or a T3 capability you looked for is missing. Once per problem; also when the user asks. Only about T3 Code, never the user's code or other tools.",
] as const;

/** Skips an optional `open...close` section; indexOf keeps the scan linear. */
const skipSection = (text: string, open: string, close: string): string | null => {
  if (!text.startsWith(open)) return text;
  const end = text.indexOf(close, open.length);
  return end === -1 ? null : text.slice(end + close.length).trimStart();
};

/** Whether `text` is exactly a buildRuntimeInstructions block (eixo or upstream). */
function isT3RuntimeBlock(text: string): boolean {
  const infoEnd = text.indexOf("</runtime_info>");
  if (infoEnd === -1 || /[\r\n]/.test(text.slice(0, infoEnd))) return false;
  const rest = skipSection(
    text.slice(infoEnd + "</runtime_info>".length).trimStart(),
    "<pull_request_linking>",
    "</pull_request_linking>",
  );
  if (rest === null) return false;
  const feedback = LEGACY_FEEDBACK_LINES.find((line) => rest.startsWith(line)) ?? "";
  const rules = skipSection(
    rest.slice(feedback.length).trimStart(),
    "<workspace_folders>",
    "</workspace_folders>",
  );
  return rules !== null && skipSection(rules, "<eixo_rules>", "</eixo_rules>") === "";
}

/** Whether text opens like the upstream prompt envelope, before its end has been seen. */
export function startsWithT3PromptInstructions(text: string): boolean {
  return T3_PROMPT_START.test(text) || text.startsWith("<eixo_team_role>");
}

/** The display cut can split the envelope or a trailing runtime block. */
export function mayContainT3PromptInstructions(text: string): boolean {
  return (
    T3_PROMPT_START.test(text) ||
    text.includes("<eixo_team_role>") ||
    T3_RUNTIME_STARTS.some((marker) => text.includes(marker))
  );
}

/** Where the user's text ends before a trailing runtime block, or -1 when the text ends otherwise. */
export function t3RuntimeSuffixStart(text: string): number {
  let start = -1;
  for (const marker of T3_RUNTIME_STARTS) {
    const idx = text.lastIndexOf(marker);
    if (idx > start) start = idx;
  }
  if (start === -1 || !isT3RuntimeBlock(text.slice(start))) return -1;
  return text.slice(0, start).replace(/(?:^\s+|\r?\n)$/, "").length;
}

/** Unwraps the upstream prompt envelope, team role, and runtime block when a provider echoes or replays a user prompt. */
export function stripT3PromptInstructions(text: string): string {
  let out = text;
  if (T3_PROMPT_START.test(out)) {
    const match = T3_PROMPT_INSTRUCTIONS_ENVELOPE.exec(out);
    out = match?.[1] ?? match?.[2] ?? out;
  } else {
    const end = t3RuntimeSuffixStart(out);
    if (end !== -1) out = out.slice(0, end);
  }
  return out.replace(EIXO_TEAM_ROLE_RE, "");
}

function prependT3OrchestrationInstructions(prompt: string, instructions: string): string {
  return `<eixo_orchestration_instructions>${instructions.trim()}</eixo_orchestration_instructions>\n\n<user_request>\n${prompt}\n</user_request>`;
}

const UNIMPLEMENTED_T3_PROVIDER_INSTRUCTION_RE =
  /\b(?:t3_background_wait|send_to_user|t3_feedback|delegate_task|orchestrator_capabilities|t3_thread_|t3_project_|t3_worktree_|t3_environment_|t3_theme_|t3_mcp_server_update|request_secret|schedule_task|html_preview|html_render|preview_open|preview_status|device_list|device_open|link_pull_request|watch_pull_request|pull_request_create)\b/u;

/** For providers whose instructions ride on the prompt; drop upstream desktop-only guidance (e.g. t3_background_wait) while preserving genuine provider guidance. */
export function t3OrchestrationPrompt(input: {
  readonly prompt: string;
  readonly hasT3Mcp: boolean;
  readonly hasDeviceTools: boolean;
  readonly hasBrowserTools: boolean;
  readonly orchestrationDelivered: boolean;
  readonly deviceInstructionsDelivered: boolean;
  readonly browserInstructionsDelivered: boolean;
  readonly providerInstructions?: string;
  readonly providerInstructionsDelivered?: boolean;
}): string {
  if (!input.hasT3Mcp) return input.prompt;
  const rawGuidance =
    input.providerInstructionsDelivered === true ? undefined : input.providerInstructions?.trim();
  const providerGuidance =
    rawGuidance && !UNIMPLEMENTED_T3_PROVIDER_INSTRUCTION_RE.test(rawGuidance)
      ? rawGuidance
      : undefined;
  return providerGuidance
    ? prependT3OrchestrationInstructions(input.prompt, providerGuidance)
    : input.prompt;
}

export function t3OrchestrationSystemPrompt(
  _hasT3Mcp: boolean,
  _hasDeviceTools: boolean,
  _hasBrowserTools: boolean,
): string | undefined {
  return undefined;
}
