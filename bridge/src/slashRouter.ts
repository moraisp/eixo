import { scoreQueryMatch } from "@t3tools/shared/searchRanking";

/** A command that the harness itself runs, as it describes it. */
export interface HarnessCommand {
  readonly name: string;
  readonly description?: string | null | undefined;
  readonly input?: { readonly hint: string } | undefined;
}

export interface UnifiedSlashItem {
  readonly name: string;
  readonly description: string | null;
  /** What the command takes, e.g. `<objective>`. */
  readonly hint: string | null;
  readonly source: string;
  readonly badge: string;
  /** Whether `//` offers it: a command, not a skill, that does something for someone in eixo. */
  readonly offered: boolean;
}

/**
 * Commands that `//` leaves out, by harness. They still run when typed. What eixo has a command of
 * its own for is not here: the TUI knows that from `BUILTIN_SLASH_SPECS` and from its plugins.
 */
const NOT_OFFERED: Readonly<Record<string, ReadonlySet<string>>> = {
  claude: new Set([
    // Skills that come with Claude, which lists them like commands. It takes them up when asked.
    "artifact-capabilities",
    "artifact-diagramming",
    "claude-api",
    "claude-approvals",
    "dataviz",
    "design",
    "design-sync",
    "eval-builder",
    "plugin-authoring",
    "run",
    "run-skill-generator",
    "slides",
    "update-config",
    "verify",
    "whiteboard",
    "workflow-authoring",
    // For its own terminal, its own developers and its own servers.
    "color",
    "focus",
    "debug",
    "heapdump",
    "workflow-launch-exec",
    // We show the agents.
    "list-agents",
    // Writes allow rules to Claude's settings, which work past our permission modes.
    "fewer-permission-prompts",
  ]),
  antigravity: new Set(["agy-customizations", "antigravity-guide", "run-workflow"]),
};

function isOffered(name: string, description: string, skills: ReadonlySet<string>, oscApp: string): boolean {
  return !(
    name.startsWith("_") ||
    /^(\(removed\)|renamed to )/iu.test(description) ||
    skills.has(name) ||
    // Claude puts this in front of the skills that it syncs, but not in front of their commands.
    skills.has(`anthropic-skills:${name}`) ||
    NOT_OFFERED[oscApp]?.has(name)
  );
}

/** Upstream lists `/feedback` for Codex but sends it from its own server. Codex would read it as a prompt. */
export function harnessCommands(
  driverKind: string,
  commands: ReadonlyArray<HarnessCommand> | undefined,
): ReadonlyArray<HarnessCommand> {
  return (commands ?? []).filter((command) => driverKind !== "codex" || command.name !== "feedback");
}

/**
 * What to send when the text is a command of the harness, or null for a prompt. `//name` means the
 * harness also when it did not list the command. The TUI runs those that it has itself before this.
 * Text that only looks like a command stays a prompt: `/tmp`, or code that begins with a `//comment`.
 */
export function harnessCommandText(text: string, listed: ReadonlyArray<HarnessCommand>): string | null {
  const trimmed = text.trim();
  if (trimmed.includes("\n") || trimmed.includes("\r")) return null;
  const [, slashes, name] = /^(\/\/?)([^\s/]+)(?:\s|$)/u.exec(trimmed) ?? [];
  if (!slashes || !name) return null;
  const isListed = listed.some((command) => command.name.replace(/^\/+/, "").toLowerCase() === name.toLowerCase());
  if (!isListed && slashes === "/") return null;
  return trimmed.slice(slashes.length - 1);
}

/**
 * Ranks provider-native slash commands and merged skills.
 * TUI built-in, trait and plugin commands are owned and merged by the Rust TUI itself
 * (`BUILTIN_SLASH_SPECS` in `src/tui/slash.rs`) so they never need to be duplicated here.
 */
export function rankSlashCommands(
  query: string,
  providerCommands: ReadonlyArray<HarnessCommand>,
  skills: ReadonlyArray<{ readonly name: string; readonly description?: string | null | undefined }>,
  oscApp: string,
): ReadonlyArray<UnifiedSlashItem> {
  const all: Array<UnifiedSlashItem> = [];
  const seen = new Set<string>();
  const skillNames = new Set(skills.map((sk) => sk.name));
  for (const cmd of providerCommands) {
    const clean = cmd.name.replace(/^\/+/, "");
    const key = clean.toLowerCase();
    if (!clean || seen.has(key)) continue;
    seen.add(key);
    all.push({
      name: clean,
      description: cmd.description ?? null,
      hint: cmd.input?.hint ?? null,
      source: oscApp,
      badge: oscApp,
      offered: isOffered(clean, cmd.description ?? "", skillNames, oscApp),
    });
  }
  for (const sk of skills) {
    const name = `skill:${sk.name}`;
    const key = name.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    all.push({
      name,
      description: sk.description ?? null,
      hint: null,
      source: "skill",
      badge: "skill",
      offered: false,
    });
  }

  const q = query.trim().replace(/^\/+/, "").toLowerCase();
  if (!q) return all;

  const scored: Array<{ item: UnifiedSlashItem; score: number }> = [];
  for (const item of all) {
    const s = scoreQueryMatch({
      value: item.name.toLowerCase(),
      query: q,
      exactBase: 0,
      prefixBase: 10,
      boundaryBase: 20,
      includesBase: 30,
      fuzzyBase: 60,
    });
    if (s !== null) {
      scored.push({ item, score: s });
    }
  }
  scored.sort((a, b) => a.score - b.score || a.item.name.localeCompare(b.item.name));
  return scored.map((x) => x.item);
}
