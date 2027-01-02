// A hook that some harnesses run before every tool. Cursor's SDK cannot ask the user at all, and agy
// edits files in the project without asking, so there the hook asks the daemon. This file is both
// ends: it puts the hook where the harness finds it, and run as a program it is the hook.
//
// Neither touches the user's own config. Cursor's hook exists only inside our SDK worker, and agy's
// is a plugin in the profile that eixo keeps for it.
import * as NodeFS from "node:fs";
import NodeFSPromises from "node:fs/promises";
import * as NodeModule from "node:module";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

import { callDaemon } from "./daemonCall.ts";

/** The hook may wait for a person, and a harness goes on without the hook once it has run out of time. */
const HOOK_TIMEOUT_SECONDS = 7 * 24 * 3600;

export type HookHarness = "cursor" | "antigravity";

const quote = (word: string): string => `'${word.replaceAll("'", `'\\''`)}'`;

const hookCommand = (harness: HookHarness, socketPath: string): string =>
  [process.execPath, NodeURL.fileURLToPath(import.meta.url), harness, socketPath].map(quote).join(" ");

/** The user's hooks with ours in front. A file that cannot be read as JSON counts as empty. */
export function withCursorHook(userHooks: string | null, command: string): string {
  let config: { version?: unknown; hooks?: Record<string, unknown> } = {};
  try {
    const parsed: unknown = JSON.parse(userHooks ?? "");
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) config = parsed;
  } catch {}
  const hooks = config.hooks && typeof config.hooks === "object" ? config.hooks : {};
  const before = Array.isArray(hooks.preToolUse) ? hooks.preToolUse : [];
  const beforeMcp = Array.isArray(hooks.beforeMCPExecution) ? hooks.beforeMCPExecution : [];
  return JSON.stringify({
    ...config,
    version: config.version ?? 1,
    hooks: {
      ...hooks,
      // MCP calls go through beforeMCPExecution, which carries mcp_server_name and mcp_server_url.
      preToolUse: [{ command, matcher: "^(?!MCP:)", timeout: HOOK_TIMEOUT_SECONDS, failClosed: true }, ...before],
      beforeMCPExecution: [{ command, timeout: HOOK_TIMEOUT_SECONDS, failClosed: true }, ...beforeMcp],
    },
  });
}

/** For the SDK worker, before it loads the SDK: `~/.cursor/hooks.json` reads as if we were in it. */
export function installCursorHook(socketPath: string): void {
  const command = hookCommand("cursor", socketPath);
  const hooksPath = NodePath.join(NodeOS.homedir(), ".cursor", "hooks.json");
  const isHooks = (path: unknown) => typeof path === "string" && NodePath.resolve(path) === hooksPath;
  const { readFile, access } = NodeFSPromises;
  NodeFSPromises.access = (async (path, mode) => {
    if (!isHooks(path)) await access(path, mode);
  }) as typeof access;
  NodeFSPromises.readFile = (async (path: Parameters<typeof readFile>[0], options: Parameters<typeof readFile>[1]) =>
    isHooks(path)
      ? withCursorHook(await readFile(hooksPath, "utf8").catch(() => null), command)
      : readFile(path, options)) as typeof readFile;
  NodeModule.syncBuiltinESMExports();
}

/** Puts the hook into agy's profile, before agy starts. */
export function installAntigravityHook(profileDirectory: string, socketPath: string): void {
  const directory = NodePath.join(profileDirectory, "config", "plugins", "eixo-permissions");
  const files = {
    "plugin.json": { name: "eixo-permissions", version: "1.0.0", description: "Asks eixo before a file is changed" },
    "hooks.json": {
      "eixo-permissions": {
        PreToolUse: [
          {
            matcher: "*",
            hooks: [{ type: "command", command: hookCommand("antigravity", socketPath), timeout: HOOK_TIMEOUT_SECONDS }],
          },
        ],
      },
    },
  };
  NodeFS.mkdirSync(directory, { recursive: true, mode: 0o700 });
  for (const [name, content] of Object.entries(files)) {
    const path = NodePath.join(directory, name);
    const temporary = `${path}.${process.pid}.tmp`;
    NodeFS.writeFileSync(temporary, `${JSON.stringify(content, null, 2)}\n`, { mode: 0o600 });
    NodeFS.renameSync(temporary, path);
  }
}

/** "ask" leaves the asking to the harness. Only agy gets it: Cursor would refuse instead. */
export interface HookAnswer {
  readonly verdict: "allow" | "ask" | "deny";
  readonly message?: string;
  /** Arguments to change before the tool runs. Only agy gets them. */
  readonly overwrite?: Readonly<Record<string, unknown>>;
}

/** The answer in the words of the harness. Saying nothing to agy leaves its own checks in force. */
export function hookOutput(harness: string, { verdict, message = "The user declined this.", overwrite }: HookAnswer): object {
  if (harness === "cursor") {
    return verdict === "allow"
      ? { permission: "allow" }
      : { permission: "deny", user_message: message, agent_message: message };
  }
  if (verdict === "allow") return overwrite ? { overwrite } : {};
  return { decision: verdict === "ask" ? "force_ask" : "deny", reason: message };
}

async function runHook(harness: string, socketPath: string): Promise<void> {
  let answer: HookAnswer;
  try {
    const chunks: Array<Buffer> = [];
    for await (const chunk of process.stdin) chunks.push(chunk as Buffer);
    const event = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
    answer = await callDaemon<HookAnswer>(socketPath, "permission.toolCall", { harness, event });
  } catch (err) {
    const reason = err instanceof Error ? err.message : String(err);
    answer = { verdict: "deny", message: `eixo could not check this (${reason}), so it did not run.` };
  }
  process.stdout.write(JSON.stringify(hookOutput(harness, answer)));
}

if (import.meta.main) await runHook(process.argv[2] ?? "", process.argv[3] ?? "");
