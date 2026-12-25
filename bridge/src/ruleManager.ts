// Standing instructions that every session gets through its harness's own channel. What the user
// wrote is in `<config>/rules/<id>.md`; what is switched off, and what was seen, is in `rules.json`.
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import { readJsonObjectForUpdate, writeFileAtomic } from "./atomicFile.ts";
import type { LeanLaunch } from "./leanHarness.ts";
import { normalizeDriverArg, readTuiSettingsJson } from "./tuiProviderHost.ts";

const DEFAULT_RULES_MAX_BYTES = 12_000;
const MIN_RULES_MAX_BYTES = 2_048;
const MAX_RULES_MAX_BYTES = 32_000;
/** Far more than any rule that goes out. */
const MAX_FILE_BYTES = 256 * 1024;
const DEFAULT_ORDER = 100;

export type RuleSessionKind = "interactive" | "executors" | "print";
export type RuleChannel = "system_prompt" | "developer_context" | "session_instructions" | "prompt";
export type RuleState = "on" | "off" | "other_harness" | "other_session" | "over_budget" | "unavailable" | "error";

const SESSION_KINDS: ReadonlyArray<RuleSessionKind> = ["interactive", "executors", "print"];
const DEFAULT_SESSIONS: ReadonlyArray<RuleSessionKind> = ["interactive", "executors"];
const HARNESSES = [
  "claudeAgent",
  "codex",
  "antigravity",
  "cursor",
  "opencode",
  "pi",
  "kiro",
  "muse",
  "fx",
  "acpRegistry",
];

const BLOCK_START = "<eixo_rules>";
const BLOCK_END = "</eixo_rules>";
const BLOCK_INTRO =
  "Standing instructions from the user for this session. They replace any earlier block like this. What the user asks for directly comes first.";

const SHOW_MEDIA_RULE =
  "Inline terminal media is enabled in eixo. Whenever you produce, inspect, compare, or are asked to show visual artifacts (images, screenshots, before/after diffs, Mermaid diagrams, charts, PDFs, HTML snapshots, video, or audio), call the tool `show_media` (its name can have a prefix, and it may have to be loaded first) and paste its single returned `⟦media:<id>⟧` line verbatim on its own line outside code fences rather than only describing results in text. Direct `![caption](/abs/path)` embeds and fenced `mermaid` blocks also render inline.";

const AGENT_SPAWNING_RULE = [
  "When opening or spawning other coding agents (for example via team skills, hooks, or terminal commands), ALWAYS launch `eixo` itself instead of raw provider CLIs (`claude`, `codex`, `cursor-agent`, `agy`, `pi`) or harness-specific wrappers/templates — unless the user explicitly asks not to use `eixo` or explicitly names another CLI.",
  'Launch interactive teammates with `eixo [--cursor|--claude|--codex|--agy|--pi|--opencode] [-m <model>] [--low|--medium|--high|--xhigh|--max] "<brief>"` (never `-p`, which runs one-shot headless print mode).',
  "This does not apply to subagents: start those with your own built-in subagent tool. If you have a `delegate` tool, use that instead of both.",
].join("\n");

/** What decides which rules a session gets. */
export interface RuleSession {
  /** Null if it is not known; then no rule is left out for its harness. */
  readonly driver: string | null;
  readonly kind: RuleSessionKind;
  readonly mediaEnabled: boolean;
  /** The file that explains how to customize eixo, or why there is none. */
  readonly customizeSkill: () => { readonly path: string } | { readonly reason: string };
}

export interface Rule {
  readonly id: string;
  readonly description: string | null;
  readonly builtIn: boolean;
  readonly harnesses: ReadonlyArray<string> | null;
  readonly sessions: ReadonlyArray<string>;
  readonly order: number;
  readonly path: string | null;
  readonly text: string;
}

interface RuleFile extends Rule {
  readonly hash: string | null;
  readonly error: string | null;
}

interface JudgedRule {
  readonly rule: Rule;
  readonly enabled: boolean;
  readonly state: RuleState;
  readonly reason: string | null;
}

export interface SkippedRule {
  readonly id: string;
  readonly reason: string;
}

/** What a session got. It does not change afterwards. */
export interface SessionRules {
  readonly block: string | null;
  readonly bytes: number;
  readonly applied: ReadonlyArray<Rule>;
  readonly skipped: ReadonlyArray<SkippedRule>;
}

export const NO_RULES: SessionRules = { block: null, bytes: 0, applied: [], skipped: [] };

interface BuiltInRule {
  readonly id: string;
  readonly description: string;
  readonly order: number;
  readonly resolve: (session: RuleSession) => { readonly text: string; readonly reason: string | null };
}

const BUILT_IN_RULES: ReadonlyArray<BuiltInRule> = [
  {
    id: "show_media",
    description: "Show images, diagrams and other media in the terminal",
    order: 10,
    resolve: (session) => ({
      text: SHOW_MEDIA_RULE,
      reason: session.mediaEnabled ? null : "Inline media is off in this session.",
    }),
  },
  {
    id: "agent_spawning",
    description: "Start other coding agents with eixo",
    order: 20,
    resolve: () => ({ text: AGENT_SPAWNING_RULE, reason: null }),
  },
  {
    id: "customize_eixo",
    description: "Read the skill before changing eixo itself",
    order: 30,
    resolve: (session) => {
      const skill = session.customizeSkill();
      return "path" in skill
        ? {
            text: `When the user wants to change eixo itself (bottom bar, colors, shortcuts, plugins, own commands), first read \`${skill.path}\`.`,
            reason: null,
          }
        : { text: "", reason: skill.reason };
    },
  },
];

const byteLength = (text: string) => Buffer.byteLength(text, "utf8");

export function ruleChannel(driver: string): RuleChannel {
  switch (driver) {
    case "claudeAgent":
    case "antigravity":
    case "pi":
      return "system_prompt";
    case "codex":
      return "developer_context";
    case "opencode":
      return "session_instructions";
    default:
      return "prompt";
  }
}

export function rulesMaxBytes(configDir: string): number {
  const value = readTuiSettingsJson(configDir).rules_max_bytes;
  if (typeof value !== "number" || !Number.isFinite(value)) return DEFAULT_RULES_MAX_BYTES;
  return Math.min(MAX_RULES_MAX_BYTES, Math.max(MIN_RULES_MAX_BYTES, Math.round(value)));
}

const ruleSection = (rule: Pick<Rule, "id" | "text">) => `## ${rule.id}\n${rule.text}`;

export function rulesBlock(rules: ReadonlyArray<Pick<Rule, "id" | "text">>): string | null {
  if (rules.length === 0) return null;
  return `${BLOCK_START}\n${[BLOCK_INTRO, ...rules.map(ruleSection)].join("\n\n")}\n${BLOCK_END}`;
}

/** Cuts text after line breaks, or inside a line that is too long by itself. Joined, the parts are the text. */
function splitText(text: string, maxBytes: number): Array<string> {
  const parts: Array<string> = [];
  let part = "";
  let size = 0;
  const add = (piece: string) => {
    const bytes = byteLength(piece);
    if (size + bytes > maxBytes && part !== "") {
      parts.push(part);
      part = "";
      size = 0;
    }
    part += piece;
    size += bytes;
  };
  for (const line of text.split(/(?<=\n)/u)) {
    if (byteLength(line) <= maxBytes) add(line);
    else for (const char of line) add(char);
  }
  if (part !== "") parts.push(part);
  return parts;
}

/**
 * The rules as Codex context entries. It cuts longer ones without a word and sorts them by key, so
 * they are packed up to `maxBytes` and numbered. Codex puts each in a tag of its own, named by the key.
 */
export function codexRuleEntries(
  rules: ReadonlyArray<Pick<Rule, "id" | "text">>,
  maxBytes: number,
): Record<string, { readonly kind: "application"; readonly value: string }> {
  if (rules.length === 0) return {};
  const values: Array<string> = [];
  let current = BLOCK_INTRO;
  for (const section of rules.map(ruleSection)) {
    const joined = `${current}\n\n${section}`;
    if (byteLength(joined) <= maxBytes) {
      current = joined;
      continue;
    }
    const parts = splitText(section, maxBytes);
    values.push(current, ...parts.slice(0, -1));
    current = parts.at(-1)!;
  }
  values.push(current);
  return Object.fromEntries(
    values.map((value, index) => [
      `eixo_rules_${String(index + 1).padStart(2, "0")}`,
      { kind: "application" as const, value },
    ]),
  );
}

/** Pi reads its additional system prompt from a file. Sessions with the same rules share it. */
export function piRulesLaunch(dir: string, block: string): LeanLaunch {
  NodeFS.mkdirSync(dir, { recursive: true, mode: 0o700 });
  const hash = NodeCrypto.createHash("sha256").update(block).digest("hex").slice(0, 16);
  const file = NodePath.join(dir, `${hash}.md`);
  writeFileAtomic(file, block, 0o600);
  return { args: `--append-system-prompt ${JSON.stringify(file)}`, environment: [] };
}

type RuleHead = Pick<Rule, "description" | "harnesses" | "sessions" | "order">;

const DEFAULT_HEAD: RuleHead = { description: null, harnesses: null, sessions: DEFAULT_SESSIONS, order: DEFAULT_ORDER };

function headValue(raw: string): string {
  const quoted = /^(["'])(.*)\1\s*(?:#.*)?$/u.exec(raw);
  return quoted ? quoted[2]! : raw.replace(/(?:^|\s+)#.*$/u, "").trim();
}

const listOf = (value: string) =>
  value.replace(/^\[(.*)\]$/u, "$1").split(/[,\s]+/u).map((name) => name.replace(/^(["'])(.*)\1$/u, "$2")).filter(Boolean);

function readHarnesses(value: string): ReadonlyArray<string> | null {
  const names = listOf(value);
  if (names.length === 0) throw new Error("`harnesses` names none.");
  const kinds = new Set<string>();
  let all = false;
  for (const name of names) {
    const kind = normalizeDriverArg(name);
    if (name.toLowerCase() === "all") all = true;
    else if (HARNESSES.includes(kind)) kinds.add(kind);
    else throw new Error(`Unknown harness \`${name}\`.`);
  }
  return all ? null : [...kinds];
}

function readSessions(value: string): ReadonlyArray<RuleSessionKind> {
  const names = listOf(value).map((name) => name.toLowerCase());
  if (names.length === 0) throw new Error("`sessions` names none.");
  const unknown = names.find((name) => !SESSION_KINDS.some((kind) => kind === name));
  if (unknown) throw new Error(`Unknown kind of session \`${unknown}\`. There are ${SESSION_KINDS.join(", ")}.`);
  return SESSION_KINDS.filter((kind) => names.includes(kind));
}

/** Splits a rule file. Throws a sentence for the user if something in it is wrong. */
export function parseRuleFile(raw: string): RuleHead & { readonly text: string } {
  const source = raw.replace(/^\uFEFF/u, "").replaceAll("\r\n", "\n");
  let head = DEFAULT_HEAD;
  let body = source;
  if (/^---[ \t]*\n/u.test(source)) {
    const match = /^---[ \t]*\n([\s\S]*?)(?<=\n)---[ \t]*(?:\n|$)/u.exec(source);
    if (!match) throw new Error("The frontmatter has no closing `---`.");
    body = source.slice(match[0].length);
    const seen = new Set<string>();
    for (const line of match[1]!.split("\n")) {
      if (!line.trim() || line.trimStart().startsWith("#")) continue;
      const pair = /^([\w-]+):(?:\s+(.*))?$/u.exec(line);
      if (!pair) throw new Error(`Cannot read \`${line.trim().slice(0, 60)}\` in the frontmatter.`);
      const key = pair[1]!;
      const value = headValue((pair[2] ?? "").trim());
      if (seen.has(key)) throw new Error(`\`${key}\` is in the frontmatter twice.`);
      seen.add(key);
      if (key === "description") head = { ...head, description: value || null };
      else if (key === "harnesses") head = { ...head, harnesses: readHarnesses(value) };
      else if (key === "sessions") head = { ...head, sessions: readSessions(value) };
      else if (key === "order") {
        const order = /^-?\d+$/u.test(value) ? Number(value) : Number.NaN;
        if (!Number.isSafeInteger(order)) throw new Error("`order` is not a whole number.");
        head = { ...head, order };
      } else throw new Error(`Unknown key \`${key}\` in the frontmatter.`);
    }
  }
  const text = body.trim();
  if (!text) throw new Error("The file has no text.");
  if (text.includes("\0")) throw new Error("This is not a text file.");
  if (text.includes(BLOCK_END)) throw new Error(`The text must not contain \`${BLOCK_END}\`.`);
  return { ...head, text };
}

const isBuiltIn = (id: string) => BUILT_IN_RULES.some((rule) => rule.id === id);

function readRuleFile(dir: string, name: string): RuleFile {
  const id = name.slice(0, -".md".length);
  const path = NodePath.join(dir, name);
  let raw = "";
  let hash: string | null = null;
  const base = { id, builtIn: false, path };
  try {
    if (!/^[a-z0-9_-]{1,64}$/u.test(id)) {
      throw new Error("The name may have only a-z, 0-9, `_` and `-`, and 64 characters at most.");
    }
    if (isBuiltIn(id)) throw new Error("This is the name of a built-in rule. Use another one.");
    const stat = NodeFS.statSync(path);
    if (!stat.isFile()) throw new Error("This is not a file.");
    if (stat.size > MAX_FILE_BYTES) throw new Error("The file is too large.");
    raw = NodeFS.readFileSync(path, "utf8");
    hash = NodeCrypto.createHash("sha256").update(raw).digest("hex").slice(0, 16);
    return { ...base, ...parseRuleFile(raw), hash, error: null };
  } catch (err) {
    const { code, message } = err as NodeJS.ErrnoException;
    const error = code ? `The file cannot be read (${code}).` : message;
    return { ...base, ...DEFAULT_HEAD, text: raw, hash, error };
  }
}

function describeSkipped(rule: JudgedRule, maxBytes: number): SkippedRule | null {
  if (rule.state === "error") return { id: rule.rule.id, reason: rule.reason ?? "It cannot be read." };
  if (rule.state !== "over_budget") return null;
  return { id: rule.rule.id, reason: `It does not fit into the ${maxBytes} bytes for rules.` };
}

export class RuleManager {
  readonly rulesDir: string;
  readonly #configDir: string;
  readonly #stateFile: string;

  constructor(configDir: string) {
    this.#configDir = configDir;
    this.rulesDir = NodePath.join(configDir, "rules");
    this.#stateFile = NodePath.join(configDir, "rules.json");
  }

  #readFiles(): Array<RuleFile> {
    let names: Array<string>;
    try {
      names = NodeFS.readdirSync(this.rulesDir);
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "ENOENT") {
        console.error("[eixo daemon] cannot read the folder of rules:", err);
      }
      return [];
    }
    const files = names.filter((name) => name.endsWith(".md") && !name.startsWith("."));
    return files.map((name) => readRuleFile(this.rulesDir, name));
  }

  #readState(): { readonly off: ReadonlySet<string>; readonly seen: ReadonlyMap<string, string> } {
    let state: { off?: unknown; seen?: unknown } = {};
    try {
      state = readJsonObjectForUpdate(this.#stateFile);
    } catch (err) {
      console.error(`[eixo daemon] cannot read which rules are off: ${(err as Error).message}`);
    }
    const seen = state.seen && typeof state.seen === "object" ? Object.entries(state.seen) : [];
    return {
      off: new Set(Array.isArray(state.off) ? state.off.filter((id): id is string => typeof id === "string") : []),
      seen: new Map(seen.filter((entry): entry is [string, string] => typeof entry[1] === "string")),
    };
  }

  /** What to tell the user if the file that says which rules are off cannot be read. */
  stateProblem(): string | null {
    try {
      readJsonObjectForUpdate(this.#stateFile);
      return null;
    } catch {
      return "rules.json cannot be read, so every rule is on";
    }
  }

  #updateState(change: { off?: ReadonlyArray<string>; seen?: Readonly<Record<string, string>> }): void {
    const state = readJsonObjectForUpdate<Record<string, unknown>>(this.#stateFile);
    NodeFS.mkdirSync(this.#configDir, { recursive: true });
    writeFileAtomic(this.#stateFile, `${JSON.stringify({ ...state, ...change }, null, 2)}\n`);
  }

  /** What a session like this one gets from the files as they are now. */
  #judge(session: RuleSession, files: ReadonlyArray<RuleFile>, maxBytes: number) {
    const { off } = this.#readState();
    const candidates = [
      ...BUILT_IN_RULES.map(({ resolve, ...rule }) => {
        const { text, reason } = resolve(session);
        const sessions: ReadonlyArray<string> = ["interactive"];
        return { rule: { ...rule, builtIn: true, harnesses: null, sessions, path: null, text }, error: null, unavailable: reason };
      }),
      ...files.map(({ hash: _hash, error, ...rule }) => ({ rule, error, unavailable: null })),
    ].sort((a, b) => a.rule.order - b.rule.order || (a.rule.id < b.rule.id ? -1 : a.rule.id > b.rule.id ? 1 : 0));

    const applied: Array<Rule> = [];
    const rules = candidates.map(({ rule, error, unavailable }): JudgedRule => {
      // The switch of that name belongs to the built-in one.
      const enabled = !off.has(rule.id) || (!rule.builtIn && isBuiltIn(rule.id));
      const is = (state: RuleState, reason: string | null = null) => ({ rule, enabled, state, reason });
      if (!enabled) return is("off");
      if (error !== null) return is("error", error);
      if (rule.harnesses && session.driver !== null && !rule.harnesses.includes(session.driver)) return is("other_harness");
      if (!rule.sessions.includes(session.kind)) return is("other_session");
      if (unavailable !== null) return is("unavailable", unavailable);
      if (byteLength(rulesBlock([...applied, rule])!) > maxBytes) return is("over_budget");
      applied.push(rule);
      return is("on");
    });
    const block = rulesBlock(applied);
    return { rules, applied, block, bytes: block === null ? 0 : byteLength(block) };
  }

  /** The rules of a session that opens now. */
  take(session: RuleSession): SessionRules {
    const maxBytes = rulesMaxBytes(this.#configDir);
    const { rules, applied, block, bytes } = this.#judge(session, this.#readFiles(), maxBytes);
    for (const { rule, state, reason } of rules) {
      if (state === "error") console.error(`[eixo daemon] ${rule.path}: ${reason}`);
    }
    return { block, bytes, applied, skipped: rules.flatMap((rule) => describeSkipped(rule, maxBytes) ?? []) };
  }

  /** The user's files that are new or changed since the last call. One that does not go out is not seen yet. */
  noteChanges(): Array<{ readonly id: string; readonly isNew: boolean }> {
    // Every file would count as new, each time.
    if (this.stateProblem() !== null) return [];
    const files = this.#readFiles();
    const { seen } = this.#readState();
    const changed = files.filter((file) => file.error === null && seen.get(file.id) !== file.hash);
    // A file that was deleted is new when it comes back.
    const next = new Map([...seen].filter(([id]) => files.some((file) => file.id === id)));
    for (const file of changed) next.set(file.id, file.hash!);
    if (changed.length > 0 || next.size !== seen.size) {
      try {
        this.#updateState({ seen: Object.fromEntries(next) });
      } catch (err) {
        console.error(`[eixo daemon] cannot note which rules were seen: ${(err as Error).message}`);
      }
    }
    return changed.map(({ id }) => ({ id, isNew: !seen.has(id) }));
  }

  list(session: RuleSession, taken: SessionRules | null) {
    const maxBytes = rulesMaxBytes(this.#configDir);
    const now = this.#judge(session, this.#readFiles(), maxBytes);
    const appliedAs = (rule: Rule) => taken?.applied.find((a) => a.id === rule.id && a.builtIn === rule.builtIn);
    const describe = ({ rule, enabled, state, reason }: JudgedRule, pending: boolean) => ({
      ...rule,
      enabled,
      bytes: byteLength(rule.text),
      state,
      reason,
      inSession: appliedAs(rule) !== undefined,
      pending,
    });
    const rules = now.rules.map((judged) => {
      const has = appliedAs(judged.rule);
      const gets = judged.state === "on" ? judged.rule : undefined;
      return describe(judged, taken !== null && has?.text !== gets?.text);
    });
    const gone = (taken?.applied ?? []).filter((a) => !now.rules.some(({ rule }) => appliedAs(rule) === a));
    return {
      rulesDir: this.rulesDir,
      driver: session.driver,
      channel: session.driver === null ? null : ruleChannel(session.driver),
      usedBytes: taken ? taken.bytes : now.bytes,
      maxBytes,
      taken: taken !== null,
      rules: [
        ...rules,
        ...gone.map((rule) =>
          describe({ rule: { ...rule, path: null }, enabled: false, state: "off", reason: null }, true),
        ),
      ],
    };
  }

  toggle(id: string, enabled: boolean): void {
    if (!isBuiltIn(id) && !this.#readFiles().some((file) => file.id === id)) {
      throw new Error(`There is no rule named '${id}'.`);
    }
    const off = new Set(this.#readState().off);
    if (enabled) off.delete(id);
    else off.add(id);
    this.#updateState({ off: [...off].sort() });
  }
}
