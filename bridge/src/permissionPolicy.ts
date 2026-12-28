// One permission system for every harness. The user picks one of five modes; this file says what that
// mode means for each harness, and what happens to a request before it reaches the screen.
//
// On the wire a mode is the upstream pair: `interactionMode` "plan" is Plan, and otherwise `runtimeMode` is
// Ask, Edits, Auto or Bypass. In Plan, `runtimeMode` keeps the mode to go back to.
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import type { ProviderInteractionMode, RuntimeMode } from "@t3tools/contracts";

export type PermissionMode = "plan" | "ask" | "edits" | "auto" | "bypass";

export interface ModePolicy {
  readonly runtimeMode: RuntimeMode;
  readonly interactionMode: ProviderInteractionMode;
}

export interface HarnessPolicy extends ModePolicy {
  readonly approvalPolicy?: unknown;
  readonly sandboxPolicy?: unknown;
}

const MODE_OF_RUNTIME: Record<RuntimeMode, PermissionMode> = {
  "approval-required": "ask",
  "auto-accept-edits": "edits",
  auto: "auto",
  "full-access": "bypass",
};

export const MODE_LABELS: Record<PermissionMode, string> = {
  plan: "Plan",
  ask: "Ask",
  edits: "Edits",
  auto: "Auto",
  bypass: "Bypass",
};

/** What `policy` lets a session do. The global bypass lifts every mode but Plan, which stays read-only. */
export function permissionModeOf(policy: ModePolicy, bypassAll = false): PermissionMode {
  if (policy.interactionMode === "plan") return "plan";
  return bypassAll ? "bypass" : MODE_OF_RUNTIME[policy.runtimeMode];
}

/**
 * The policy as this harness must get it.
 *
 * Plan never keeps the power of the mode behind it: Codex and Cursor take their sandbox from
 * `runtimeMode` alone, so Plan over Bypass would otherwise run without one.
 */
export function harnessPolicy(driverKind: string, policy: ModePolicy, bypassAll = false): HarnessPolicy {
  const mode = permissionModeOf(policy, bypassAll);
  if (driverKind === "cursor" && mode !== "auto") {
    // Cursor's SDK has no way to ask: with its reviewer or its sandbox on, it refuses instead. Our
    // hook asks before every action in these modes (see permissionHook.ts), so both stay off.
    return {
      interactionMode: policy.interactionMode,
      runtimeMode: mode === "plan" ? "approval-required" : mode === "bypass" ? "full-access" : policy.runtimeMode,
      approvalPolicy: "never",
      sandboxPolicy: { type: "dangerFullAccess" },
    };
  }
  if (mode === "plan") {
    // Pi's adapter rejects interactionMode: "plan"; run it supervised so eixo refuses edits and asks on commands.
    return {
      interactionMode: driverKind === "pi" ? "default" : "plan",
      runtimeMode: "approval-required",
    };
  }
  if (mode !== "bypass") return { interactionMode: "default", runtimeMode: policy.runtimeMode };
  return {
    interactionMode: "default",
    runtimeMode: "full-access",
    // The policy upstream uses in full access anyway. Spelled out, it stops accepting the commands that
    // Codex itself calls dangerous, and they reach the user.
    ...(driverKind === "codex"
      ? {
          approvalPolicy: {
            granular: {
              mcp_elicitations: true,
              request_permissions: false,
              rules: false,
              sandbox_approval: false,
              skill_approval: false,
            },
          },
          sandboxPolicy: { type: "dangerFullAccess" },
        }
      : {}),
  };
}

export type Verdict = "ask" | "accept" | "decline";

/** What an answer "for this session" covers. It ends when the mode changes. */
export type Grant = "command" | "file-change" | `tool:${string}` | `same:${string}`;

/**
 * What "for this session" covers in this harness, by what the harness makes of it: Claude goes by the
 * command, all others by the kind of action. Claude forgets it when its idle process is closed, so
 * we remember the command, word for word. Of an edit it only sends a title, which is not enough.
 */
export function grantFor(
  driverKind: string,
  kind: string,
  detail: { readonly prompt?: unknown; readonly reason?: unknown } | undefined,
): Grant | undefined {
  if (kind !== "command" && kind !== "file-change") return undefined;
  if (driverKind !== "claudeAgent") return kind;
  const { prompt, reason } = detail ?? {};
  if (kind !== "command" || typeof prompt !== "string" || !prompt.trim()) return undefined;
  return `same:${JSON.stringify([prompt, reason ?? null])}`;
}

/** The answers to choose from where "for this session" covers more than what is asked. */
export function optionsFor(grant: Grant): ReadonlyArray<{ decision: string; label: string }> | undefined {
  const all = grant === "command" ? "commands" : grant === "file-change" ? "edits" : null;
  if (!all) return undefined;
  return [
    { decision: "accept", label: "Allow" },
    { decision: "acceptForSession", label: `Allow all ${all} this session` },
    { decision: "decline", label: "Deny" },
  ];
}

export interface PermissionRequest {
  readonly kind: string;
  /** The harness asks although it bypasses: its own safety check, or an ask rule of the user. */
  readonly safetyCheck?: boolean;
  readonly grant?: Grant;
}

const APPROVAL_KINDS = new Set(["command", "file-read", "file-change", "mcp-elicitation", "permission", "dynamic_tool_call"]);

export const isApprovalKind = (kind: string): boolean => APPROVAL_KINDS.has(kind);

/** Decides a request that a harness sent us, or says that the user must. */
export function decideRequest(
  request: PermissionRequest,
  mode: PermissionMode,
  options: { readonly grants?: ReadonlySet<Grant>; readonly safetyPrompts?: "ask" | "deny" } = {},
): Verdict {
  if (!isApprovalKind(request.kind)) return "ask";
  if (mode === "plan") return request.kind === "file-change" ? "decline" : request.kind === "file-read" ? "accept" : "ask";
  // Only the user can wave a safety check through, whatever they allowed before.
  if (request.safetyCheck) return mode === "bypass" && options.safetyPrompts === "deny" ? "decline" : "ask";
  if (mode === "bypass") return "accept";
  return request.grant !== undefined && options.grants?.has(request.grant) ? "accept" : "ask";
}

/**
 * The tool of our own MCP server that a harness asks about, going by the exact words it uses: agy
 * shows it as a command, and Codex as a question of the server.
 */
export function ownToolAskedFor(
  kind: string,
  detail: { readonly prompt?: unknown; readonly appName?: unknown },
  driverKind?: string,
): string | null {
  const prompt = typeof detail.prompt === "string" ? detail.prompt : "";
  if (kind === "command") {
    if (driverKind !== undefined && driverKind !== "antigravity") return null;
    return /^Run mcp_t3-code_(\w+)$/u.exec(prompt)?.[1] ?? null;
  }
  if (kind !== "mcp-elicitation" || detail.appName !== "t3-code") return null;
  return /^Allow the t3-code MCP server to run tool "(\w+)"\?$/u.exec(prompt)?.[1] ?? null;
}

/** Starts the reason of a removal that Claude flags, so that every mode can tell it is a safety check. */
const REMOVAL_CHECK_PREFIX = "Removal safety check: ";

const CLAUDE_REMOVAL_REASONS = [
  /^Dangerous rm(?:dir)?\b/iu,
  /\bdangerous removal\b/iu,
  /^This shell -c script runs rm and could not be checked$/u,
  /^A permission rule denies a command in this shell -c script$/u,
];

/**
 * Upstream declines the removals that Claude flags in bypass by itself, going by the words of the reason,
 * and the user never hears of it. Reworded, the request goes on to the user. Null leaves it alone.
 */
export function surfacedRemovalReason(reason: string | undefined): string | null {
  // eslint-disable-next-line no-control-regex
  const plain = (reason ?? "").replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/gu, "").trim();
  if (!CLAUDE_REMOVAL_REASONS.some((pattern) => pattern.test(plain))) return null;
  return REMOVAL_CHECK_PREFIX + plain.replace(/\bdangerous removal\b/giu, "risky removal");
}

export const isSafetyCheckReason = (reason: unknown): boolean =>
  typeof reason === "string" && reason.startsWith(REMOVAL_CHECK_PREFIX);

// What the hook reports (see permissionHook.ts) ------------------------------------------------------

export interface ToolCall {
  readonly tool: string;
  readonly input: Record<string, unknown>;
}

export interface ToolAction extends PermissionRequest {
  readonly prompt: string;
  /** Files the action changes, when it names them. */
  readonly paths?: ReadonlyArray<string>;
}

const CURSOR_READ_TOOLS = new Set([
  "read", "grep", "list", "ls", "glob", "readlints", "semanticsearch", "codebasesearch", "filesearch", "websearch",
  "fetchrules", "todowrite", "updatetodos", "readtodos", "askquestion", "createplan", "switchmode", "await",
  "getmcptools", "listmcpresources",
]);
const CURSOR_EDIT_TOOLS = new Set(["write", "delete", "edit", "strreplace", "editnotebook", "applypatch", "multiedit"]);
const CURSOR_SHELL_TOOLS = new Set(["shell", "backgroundshell", "writeshellstdin"]);
/** A subagent asks for each thing it does itself. */
const CURSOR_AGENT_TOOLS = new Set(["task", "subagent"]);

const text = (value: unknown): string => (typeof value === "string" ? value : "");

/** What a Cursor tool call does, or null for one that only reads or whose parts ask by themselves. */
export function cursorAction(call: ToolCall): ToolAction | null {
  const name = call.tool.replace(/[^A-Za-z]/gu, "").toLowerCase();
  if (CURSOR_READ_TOOLS.has(name) || CURSOR_AGENT_TOOLS.has(name)) return null;
  if (CURSOR_SHELL_TOOLS.has(name)) {
    const command = text(call.input.command);
    if (isClearlyReadOnlyCommand(command)) return null;
    return { kind: "command", grant: "command", prompt: command || `Type into shell ${text(call.input.shell_id)}` };
  }
  if (CURSOR_EDIT_TOOLS.has(name)) {
    const paths = [call.input.file_path, call.input.path, call.input.target_file].map(text).filter(Boolean);
    const verb = name === "delete" ? "Delete" : "Edit";
    return { kind: "file-change", grant: "file-change", prompt: `${verb} ${paths.join(", ") || "a file"}`, paths };
  }
  // MCP tools come as "MCP:<tool>". Anything we do not know asks as well.
  return toolAction(call.tool.replace(/^MCP:/u, ""), call.input);
}

/** Running a tool that we know nothing about but its name. */
export function toolAction(tool: string, input: unknown): ToolAction {
  const args = JSON.stringify(input ?? {});
  return {
    kind: "permission",
    grant: `tool:${tool}`,
    prompt: args === "{}" ? `Run ${tool}` : `Run ${tool}\n${args.length > 2_000 ? `${args.slice(0, 2_000)}…` : args}`,
  };
}

const AGY_EDIT_TOOL = /(?:^|_)(?:write|edit|replace|create|delete|remove|move|rename|patch|insert|change|notebook|propose_code|code_action|git_commit)/u;
const AGY_CODE_KEY = /(?:^target$|content|text|code|snippet|replacement|body|diff|old|new)/iu;
const AGY_PATH_KEY = /^(?:.*(?:path|file|dir(?:ectory)?)|source|destination)$/iu;

/** The file change in an agy tool call. Null for all else: agy asks about that by itself. */
export function agyAction(call: ToolCall): ToolAction | null {
  const name = call.tool.toLowerCase();
  if (!AGY_EDIT_TOOL.test(name) || /^(?:browser_|mcp_|read_)/u.test(name)) return null;
  const paths = Object.entries(call.input)
    .filter(
      ([key, value]) =>
        !AGY_CODE_KEY.test(key) && AGY_PATH_KEY.test(key) && typeof value === "string" && value !== "",
    )
    .map(([, value]) => text(value));
  return { kind: "file-change", grant: "file-change", prompt: `${call.tool} ${paths.join(", ")}`.trim(), paths };
}

/** Whether a call that the hook reported may run in this mode. */
export function decideAction(
  action: ToolAction,
  mode: PermissionMode,
  options: { readonly cwd: string; readonly grants?: ReadonlySet<Grant> },
): Verdict {
  // Auto is the harness's own reviewer, which judges the call by itself.
  if (mode === "auto") return "accept";
  const verdict = decideRequest(action, mode, options);
  if (verdict !== "ask" || mode !== "edits" || action.kind !== "file-change") return verdict;
  const paths = action.paths ?? [];
  return paths.length > 0 && paths.every((path) => isInside(path, options.cwd) && !isProtected(path, options.cwd))
    ? "accept"
    : "ask";
}

/** What git, a shell, an editor or an agent runs by itself later. Changing it is running a command. */
const PROTECTED_NAMES = new Set([
  ".git", ".gitconfig", ".gitmodules", ".husky", ".vscode", ".idea", ".ssh", ".config",
  ".claude", ".claude.json", ".mcp.json", ".cursor", ".codex", ".gemini", ".agents", ".agent", ".opencode", ".pi",
  "opencode.json", "opencode.jsonc",
  ".bashrc", ".bash_profile", ".bash_login", ".bash_logout", ".profile",
  ".zshrc", ".zshenv", ".zprofile", ".zlogin", ".zlogout", ".envrc", ".ripgreprc", ".npmrc",
]);

function eixoProtectedDirs(): ReadonlyArray<string> {
  const home = NodeOS.homedir();
  const dirs = [
    process.env.EIXO_CONFIG_DIR?.trim(),
    process.env.EIXO_DATA_DIR?.trim(),
    process.env.XDG_CONFIG_HOME?.trim() ? NodePath.join(process.env.XDG_CONFIG_HOME.trim(), "eixo") : "",
    process.env.XDG_DATA_HOME?.trim() ? NodePath.join(process.env.XDG_DATA_HOME.trim(), "eixo") : "",
    NodePath.join(home, ".config", "eixo"),
    NodePath.join(home, ".local", "share", "eixo"),
    NodePath.join(home, "Library", "Application Support", "eixo"),
  ];
  return dirs.filter((d): d is string => Boolean(d));
}

/** True when `path` is, or is below, a protected name in `root` or eixo's own config/data folders. */
function isProtected(path: string, root: string): boolean {
  const typed = NodePath.resolve(root, path);
  if (eixoProtectedDirs().some((dir) => isInside(typed, dir))) return true;
  return [
    NodePath.relative(NodePath.resolve(root), typed),
    NodePath.relative(realTarget(NodePath.resolve(root)), realTarget(typed)),
  ].some((name) => name.toLowerCase().split(NodePath.sep).some((part) => PROTECTED_NAMES.has(part)));
}

/** Where a write to `target` would end up. Empty for a link that leads nowhere. */
function realTarget(target: string): string {
  try {
    return NodeFS.realpathSync(target);
  } catch {
    // A link that leads nowhere would still be written through.
    try {
      if (NodeFS.lstatSync(target).isSymbolicLink()) return "";
    } catch {}
    const parent = NodePath.dirname(target);
    const above = parent === target ? target : realTarget(parent);
    return above && NodePath.join(above, NodePath.basename(target));
  }
}

/** True when `path` is in `root` after following symlinks. The file itself may not exist yet. */
export function isInside(path: string, root: string): boolean {
  // Taken as relative these would be in the root, but the harness may expand them.
  if (!root || /^(?:~|[a-z]+:\/\/)/iu.test(path)) return false;
  const base = realTarget(NodePath.resolve(root));
  if (base === "") return false;
  const target = realTarget(NodePath.resolve(root, path));
  return target !== "" && (target === base || target.startsWith(base.endsWith(NodePath.sep) ? base : base + NodePath.sep));
}

const READ_ONLY_COMMANDS = new Set([
  "ls", "pwd", "cat", "head", "tail", "wc", "stat", "du", "df", "which", "realpath", "basename", "dirname",
  "grep", "rg", "whoami", "id", "uname", "true", "echo",
]);
const READ_ONLY_GIT = new Set(["status", "log", "diff", "show", "rev-parse", "ls-files", "blame", "describe"]);
/** Options that run a program or write a file. Git also takes any clear beginning of a long option. */
const RISKY_OPTIONS = /^(?:--(?:pre|hostname-bin|search-zip|ou|ext|te)|-[A-Za-z]*z)/u;

/**
 * True only for one plain command that cannot change anything. Whatever needs more than a look, such
 * as a pipe, a quote or a variable, counts as not clear.
 */
export function isClearlyReadOnlyCommand(command: string): boolean {
  const line = command.trim();
  if (!/^[A-Za-z0-9 _./,:@%+=~^-]+$/u.test(line)) return false;
  const [program = "", ...args] = line.split(/ +/u);
  if (args.some((arg) => RISKY_OPTIONS.test(arg))) return false;
  return program === "git" ? READ_ONLY_GIT.has(args[0] ?? "") : READ_ONLY_COMMANDS.has(program);
}

// What the agent is told -------------------------------------------------------------------------

const MODE_NOTES: Record<PermissionMode, string> = {
  plan: "Plan. Read-only: file edits are refused and commands that change something need the user's approval. Research, then present a plan.",
  ask: "Ask. The user approves commands and file edits.",
  edits: "Edits. File edits inside the project run at once, except to files that git, a shell or an agent runs; the user approves the rest.",
  auto: "Auto. A reviewer approves safe actions and may refuse others.",
  bypass: "Bypass. Nothing needs approval, except what your own safety checks stop.",
};

/** One line for the prompt, sent whenever the mode is not the one the agent was told last. */
export const permissionModeNote = (mode: PermissionMode): string =>
  `<permission_mode>${MODE_NOTES[mode]}</permission_mode>`;
