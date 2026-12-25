import type { ProviderInstanceEnvEntry } from "./tuiProviderHost.ts";

/**
 * What a session gets of its harness's own tools. `core` is what it takes to do a task: files,
 * commands and the web. `read` is `core` without the tools that edit.
 */
export type SessionToolset = "full" | "core" | "read";

export function parseToolset(value: unknown): SessionToolset {
  return value === "core" || value === "read" ? value : "full";
}

/** How a harness is started with less than it has. */
export interface LeanLaunch {
  readonly args: string;
  readonly environment: ReadonlyArray<ProviderInstanceEnvEntry>;
}

const CLAUDE_READ_TOOLS = ["Bash", "Read", "WebSearch", "WebFetch"];
const CLAUDE_EDIT_TOOLS = ["Edit", "Write"];

/**
 * Null starts the harness as it is. Only Claude has something to leave out: its tool definitions
 * are most of the first request (about 27,000 tokens against 7,000 with the core ones).
 */
export function leanLaunch(session: {
  readonly driverKind: string;
  readonly toolset: SessionToolset;
  readonly inheritSkills: boolean;
  readonly inheritMcp: boolean;
}): LeanLaunch | null {
  if (session.driverKind !== "claudeAgent" || session.toolset === "full") return null;
  const tools = [
    ...CLAUDE_READ_TOOLS,
    ...(session.toolset === "core" ? CLAUDE_EDIT_TOOLS : []),
    ...(session.inheritSkills ? ["Skill"] : []),
    // Without it, the tools of all MCP servers are part of every request.
    ...(session.inheritMcp ? ["ToolSearch"] : []),
  ];
  const off = (name: string) => ({ name, value: "0", sensitive: false });
  const on = (name: string) => ({ name, value: "1", sensitive: false });
  return {
    // The last `--tools` counts, and the adapter's own comes before these arguments.
    args: [`--tools=${tools.join(",")}`, ...(session.inheritMcp ? [] : ["--strict-mcp-config"])].join(" "),
    environment: [
      on("CLAUDE_CODE_DISABLE_AUTO_MEMORY"),
      on("CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS"),
      ...(session.inheritMcp ? [] : [off("ENABLE_CLAUDEAI_MCP_SERVERS")]),
    ],
  };
}
