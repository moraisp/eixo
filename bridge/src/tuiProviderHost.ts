import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

export function readTuiSettingsJson(configDir: string): Readonly<Record<string, unknown>> {
  const file = NodePath.join(configDir, "settings.json");
  try {
    const parsed = JSON.parse(NodeFS.readFileSync(file, "utf8")) as unknown;
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : {};
  } catch {
    return {};
  }
}

export interface TuiPaths {
  readonly dataDir: string;
  readonly runtimeDir: string;
  readonly sessionsDir: string;
  readonly logsDir: string;
  readonly configDir: string;
  readonly cacheDir: string;
  readonly compileCacheDir: string;
  /** The skills that come with eixo. */
  readonly skillsDir: string;
  readonly socketPath: string;
}

export function ensurePrivateDir(dir: string): void {
  const uid = typeof process.getuid === "function" ? process.getuid() : undefined;
  let st = NodeFS.lstatSync(dir, { throwIfNoEntry: false });
  if (!st) {
    NodeFS.mkdirSync(dir, { recursive: true, mode: 0o700 });
    st = NodeFS.lstatSync(dir);
  }
  if (st.isSymbolicLink() || !st.isDirectory() || (uid !== undefined && st.uid !== uid)) {
    throw new Error(`Refusing the private folder ${dir}: it is a link or belongs to someone else.`);
  }
  NodeFS.chmodSync(dir, 0o700);
}

export function resolveTuiPaths(opts?: {
  readonly env?: NodeJS.ProcessEnv;
  readonly homeDir?: string;
  readonly platform?: NodeJS.Platform;
}): TuiPaths {
  const env = opts?.env ?? process.env;
  const home = opts?.homeDir ?? NodeOS.homedir();
  const platform = opts?.platform ?? process.platform;
  const isDarwin = platform === "darwin";
  const xdgData =
    env.XDG_DATA_HOME ||
    (isDarwin ? NodePath.join(home, "Library", "Application Support") : NodePath.join(home, ".local", "share"));
  const xdgConfig =
    env.XDG_CONFIG_HOME ||
    (isDarwin ? NodePath.join(home, "Library", "Application Support") : NodePath.join(home, ".config"));
  const xdgCache =
    env.XDG_CACHE_HOME ||
    (isDarwin ? NodePath.join(home, "Library", "Caches") : NodePath.join(home, ".cache"));
  const xdgRuntime =
    env.XDG_RUNTIME_DIR ||
    NodePath.join("/tmp", `eixo-${typeof process.getuid === "function" ? process.getuid() : "user"}`);

  const dataDir = env.EIXO_DATA_DIR?.trim() || NodePath.join(xdgData, "eixo");
  const configDir = env.EIXO_CONFIG_DIR?.trim() || NodePath.join(xdgConfig, "eixo");
  const cacheDir = env.EIXO_CACHE_DIR?.trim() || NodePath.join(xdgCache, "eixo");
  const socketPath = env.EIXO_SOCKET?.trim() || NodePath.join(xdgRuntime, "eixo.sock");

  return {
    dataDir,
    runtimeDir: NodePath.join(dataDir, "runtime"),
    sessionsDir: NodePath.join(dataDir, "sessions"),
    logsDir: NodePath.join(dataDir, "logs"),
    configDir,
    cacheDir,
    compileCacheDir: NodePath.join(cacheDir, "compile-cache"),
    skillsDir: NodePath.resolve(import.meta.dirname, "../../skills"),
    socketPath,
  };
}

export function driverToOscApp(driverKind: string): string {
  switch (driverKind) {
    case "claudeAgent":
      return "claude";
    case "acpRegistry":
      return "acp";
    default:
      return driverKind;
  }
}

export function normalizeDriverArg(raw: string): string {
  const lower = raw.trim().toLowerCase();
  switch (lower) {
    case "agy":
    case "antigravity":
      return "antigravity";
    case "claude":
    case "claudeagent":
    case "claude-code":
    case "claude_code":
      return "claudeAgent";
    case "codex":
      return "codex";
    case "cursor":
    case "grok":
    case "grok-build":
      return "cursor";
    case "pi":
      return "pi";
    case "opencode":
      return "opencode";
    case "kiro":
      return "kiro";
    case "muse":
      return "muse";
    case "fx":
      return "fx";
    case "acp":
    case "acpregistry":
      return "acpRegistry";
    default:
      return raw.trim();
  }
}

const EXPLICIT_HARNESS_IDLE_ENV = process.env.EIXO_HARNESS_IDLE_MS?.trim();
export const DEFAULT_HARNESS_IDLE_MS = Number(EXPLICIT_HARNESS_IDLE_ENV || 120_000);
export const DEFAULT_DAEMON_IDLE_MS = Number(process.env.EIXO_DAEMON_IDLE_MS || 120_000);

export const TIERED_HARNESS_IDLE_MS: Readonly<Record<string, number>> = {
  pi: 30 * 60_000,
  antigravity: 30 * 60_000,
  codex: 8 * 60_000,
};
export const NO_RESUME_IDLE_TIMEOUT_MS = 30 * 60_000;
export const PREPARED_COMPACTION_IDLE_PIN_MS = 30 * 60_000;
const MAX_IDLE_COMPACT_PIN_MS = 65 * 60_000;

export type TuiIdleCompactionMode = "off" | "on_return" | "before_cache_expires";

export function normalizeIdleCompactionMode(raw: unknown): TuiIdleCompactionMode {
  if (typeof raw !== "string") return "on_return";
  const lower = raw.trim().toLowerCase();
  if (lower === "off" || lower === "false" || lower === "none" || lower === "disabled") {
    return "off";
  }
  if (
    lower === "before_cache_expires" ||
    lower === "before-cache-expires" ||
    lower === "beforecacheexpires" ||
    lower === "auto"
  ) {
    return "before_cache_expires";
  }
  return "on_return";
}

export function resolveIdleCompactionMode(configDir: string): TuiIdleCompactionMode {
  if (process.env.EIXO_IDLE_COMPACT === "1") return "before_cache_expires";
  if (process.env.EIXO_IDLE_COMPACT === "0") return "off";
  const cfg = readTuiSettingsJson(configDir);
  return normalizeIdleCompactionMode(cfg.idle_compaction_mode);
}

/**
 * Computes how long a harness runtime should stay warm before reaping, matching upstream's
 * tiered idle policy (Pi 30m for cache warmer, Antigravity 30m, Codex 8m, non-resumable 30m),
 * while also pinning runtimes that hold paid prepared compaction or an armed idle compaction timer.
 */
export function computeHarnessIdleTimeoutMs(input: {
  readonly driverKind: string;
  readonly runtimeIdleTimeoutMs?: number | null | undefined;
  readonly canResume?: boolean;
  readonly hasPreparedCompaction?: boolean;
  readonly idleCompactFireAtMs?: number | null | undefined;
  readonly nowMs?: number;
  readonly explicitOverrideMs?: number | null | undefined;
}): number {
  if (input.explicitOverrideMs !== undefined && input.explicitOverrideMs !== null) {
    return input.explicitOverrideMs;
  }
  if (EXPLICIT_HARNESS_IDLE_ENV && Number.isFinite(DEFAULT_HARNESS_IDLE_MS)) {
    return DEFAULT_HARNESS_IDLE_MS;
  }
  let timeoutMs =
    typeof input.runtimeIdleTimeoutMs === "number" && Number.isFinite(input.runtimeIdleTimeoutMs) && input.runtimeIdleTimeoutMs > 0
      ? input.runtimeIdleTimeoutMs
      : TIERED_HARNESS_IDLE_MS[input.driverKind] ??
        (input.canResume === false ? NO_RESUME_IDLE_TIMEOUT_MS : DEFAULT_HARNESS_IDLE_MS);

  if (input.hasPreparedCompaction) {
    timeoutMs = Math.max(timeoutMs, PREPARED_COMPACTION_IDLE_PIN_MS);
  }
  if (typeof input.idleCompactFireAtMs === "number" && Number.isFinite(input.idleCompactFireAtMs)) {
    const now = input.nowMs ?? Date.now();
    const needed = Math.min(MAX_IDLE_COMPACT_PIN_MS, Math.max(0, input.idleCompactFireAtMs - now) + 60_000);
    timeoutMs = Math.max(timeoutMs, needed);
  }
  return timeoutMs;
}

/**
 * Extracts `CURSOR_API_KEY` from a dotenv-style file (e.g. `~/.config/cursor/native-agent.env`),
 * supporting optional `export ` prefix and single/double quotes.
 */
export function parseCursorEnvFileApiKey(raw: string): string | null {
  for (const rawLine of raw.split(/\r?\n/u)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    const match = /^(?:export\s+)?CURSOR_API_KEY\s*=\s*(.*)$/u.exec(line);
    if (!match) continue;
    let value = (match[1] ?? "").trim();
    if (
      (value.startsWith('"') && value.endsWith('"') && value.length >= 2) ||
      (value.startsWith("'") && value.endsWith("'") && value.length >= 2)
    ) {
      value = value.slice(1, -1).trim();
    } else {
      const commentIdx = value.indexOf(" #");
      if (commentIdx >= 0) value = value.slice(0, commentIdx).trim();
    }
    if (value.length > 0) return value;
  }
  return null;
}

/**
 * Discovers a `CURSOR_API_KEY` from standard Cursor CLI env files when neither
 * `process.env.CURSOR_API_KEY` nor stored OAuth credentials are present.
 */
export function discoverCursorApiKeyFromEnvFiles(opts?: {
  readonly env?: NodeJS.ProcessEnv;
  readonly homeDir?: string;
  readonly platform?: NodeJS.Platform;
}): { readonly apiKey: string; readonly sourcePath: string } | null {
  const env = opts?.env ?? process.env;
  const home = opts?.homeDir ?? NodeOS.homedir();
  const platform = opts?.platform ?? process.platform;
  const candidates: Array<string> = [];
  const cursorCfg = env.CURSOR_CONFIG_DIR?.trim();
  if (cursorCfg) {
    candidates.push(NodePath.join(cursorCfg, "native-agent.env"));
  }
  const xdgCfg = env.XDG_CONFIG_HOME?.trim();
  if (xdgCfg) {
    candidates.push(NodePath.join(xdgCfg, "cursor", "native-agent.env"));
  }
  candidates.push(
    NodePath.join(home, ".config", "cursor", "native-agent.env"),
    NodePath.join(home, ".cursor", "native-agent.env"),
  );
  if (platform === "darwin") {
    candidates.push(
      NodePath.join(home, "Library", "Application Support", "cursor", "native-agent.env"),
      NodePath.join(home, "Library", "Application Support", "Cursor", "native-agent.env"),
    );
  }
  const seen = new Set<string>();
  for (const filePath of candidates) {
    const resolved = NodePath.resolve(filePath);
    if (seen.has(resolved)) continue;
    seen.add(resolved);
    try {
      const st = NodeFS.statSync(resolved);
      if (!st.isFile() || st.size === 0 || st.size > 64 * 1024) continue;
      const key = parseCursorEnvFileApiKey(NodeFS.readFileSync(resolved, "utf8"));
      if (key) return { apiKey: key, sourcePath: resolved };
    } catch {}
  }
  return null;
}

/**
 * Matches `ProviderCredentialStore.make(driver, bindingId)` filename in the upstream ServerSecretStore.
 */
export function providerCredentialSecretFilename(driver: string, bindingId: string): string {
  const hash = NodeCrypto.createHash("sha256")
    .update(`${driver.length}:${driver}${bindingId}`)
    .digest("hex");
  return `provider-auth-${hash}.bin`;
}

/**
 * Checks whether an executable binary exists on PATH (or at an explicit path).
 */
export function isExecutableOnPath(
  command: string,
  opts?: { readonly env?: NodeJS.ProcessEnv },
): boolean {
  const trimmed = command.trim();
  if (!trimmed) return false;
  const checkFile = (filePath: string): boolean => {
    try {
      const st = NodeFS.statSync(filePath);
      if (!st.isFile()) return false;
      NodeFS.accessSync(filePath, NodeFS.constants.X_OK);
      return true;
    } catch {
      return false;
    }
  };
  if (trimmed.includes("/") || trimmed.includes("\\")) {
    return checkFile(trimmed);
  }
  const env = opts?.env ?? process.env;
  const pathVal = env.PATH ?? "";
  for (const dir of pathVal.split(NodePath.delimiter)) {
    if (!dir) continue;
    if (checkFile(NodePath.join(dir, trimmed))) return true;
  }
  return false;
}

const DRIVER_BINARY_CANDIDATES: Readonly<Record<string, ReadonlyArray<string>>> = {
  antigravity: ["agy"],
  claudeAgent: ["claude"],
  codex: ["codex"],
  pi: ["pi"],
  opencode: ["opencode"],
  kiro: ["kiro-cli", "kiro"],
  muse: ["muse"],
  fx: ["fx"],
};

function hasNonEmptyFile(filePath: string): boolean {
  try {
    const st = NodeFS.statSync(filePath);
    return st.isFile() && st.size > 0;
  } catch {
    return false;
  }
}

function hasManagedProviderDir(driverKind: string, runtimeDir: string, homeDir: string): boolean {
  const dirs = [
    NodePath.join(runtimeDir, "userdata", "providers", driverKind),
    NodePath.join(homeDir, ".t3", "userdata", "providers", driverKind),
  ];
  for (const d of dirs) {
    try {
      const entries = NodeFS.readdirSync(d);
      if (entries.length > 0) return true;
    } catch {}
  }
  return false;
}

/**
 * Fast synchronous pre-check to determine whether a provider driver could be configured on this
 * machine (avoiding unnecessary Effect scope creation and subprocess probes for uninstalled CLIs).
 */
export function hasLocalDriverCandidate(
  driverKind: string,
  opts?: {
    readonly env?: NodeJS.ProcessEnv;
    readonly homeDir?: string;
    readonly runtimeDir?: string;
    readonly loaded?: boolean;
  },
): boolean {
  if (opts?.loaded) return true;
  if (driverKind === "acpRegistry") return false;
  const env = opts?.env ?? process.env;
  const homeDir = opts?.homeDir ?? NodeOS.homedir();
  const runtimeDir = opts?.runtimeDir ?? "";

  if (driverKind === "cursor") {
    if (env.CURSOR_API_KEY?.trim() || env.CURSOR_AUTH_TOKEN?.trim()) return true;
    const secretFile = providerCredentialSecretFilename("cursor", "cursor");
    if (runtimeDir && hasNonEmptyFile(NodePath.join(runtimeDir, "userdata", "secrets", secretFile))) {
      return true;
    }
    const t3Home = env.T3CODE_HOME?.trim();
    if (t3Home && hasNonEmptyFile(NodePath.join(t3Home, "userdata", "secrets", secretFile))) {
      return true;
    }
    if (hasNonEmptyFile(NodePath.join(homeDir, ".t3", "userdata", "secrets", secretFile))) {
      return true;
    }
    return discoverCursorApiKeyFromEnvFiles({ env, homeDir }) !== null;
  }

  const binaries = DRIVER_BINARY_CANDIDATES[driverKind];
  if (!binaries) return false;
  for (const bin of binaries) {
    if (isExecutableOnPath(bin, { env })) return true;
  }
  if (
    (driverKind === "antigravity" || driverKind === "claudeAgent" || driverKind === "codex") &&
    runtimeDir &&
    hasManagedProviderDir(driverKind, runtimeDir, homeDir)
  ) {
    return true;
  }
  return false;
}

/**
 * Determines whether a probed provider snapshot represents a configured, usable harness.
 */
export function isConfiguredDriverSnapshot(snap: {
  readonly installed?: boolean;
  readonly status?: string;
  readonly auth?: { readonly status?: string } | null;
}): boolean {
  if (snap.installed !== true) return false;
  const authStatus = snap.auth?.status ?? "unknown";
  if (authStatus === "unauthenticated") return false;
  return snap.status === "ready" || authStatus === "authenticated";
}

/**
 * Unwraps nested Error / Effect tagged-error `.cause` chains so actionable root details
 * (such as `ProviderSetupError.detail`) are never hidden behind generic wrapper messages.
 */
export function formatRpcError(err: unknown): string {
  const parts: Array<string> = [];
  const seen = new Set<unknown>();
  let cur: unknown = err;
  for (let depth = 0; depth < 6 && cur !== undefined && cur !== null && !seen.has(cur); depth += 1) {
    seen.add(cur);
    let text = "";
    if (typeof cur === "object") {
      const rec = cur as { detail?: unknown; message?: unknown };
      if (typeof rec.detail === "string" && rec.detail.trim().length > 0) {
        text = rec.detail.trim();
      } else if (cur instanceof Error && cur.message.trim().length > 0) {
        text = cur.message.trim();
      } else if (typeof rec.message === "string" && rec.message.trim().length > 0) {
        text = rec.message.trim();
      }
    } else if (typeof cur === "string" && cur.trim().length > 0) {
      text = cur.trim();
    }
    if (text && !parts.includes(text)) {
      parts.push(text);
    }
    cur = typeof cur === "object" && "cause" in cur ? (cur as { cause?: unknown }).cause : undefined;
  }
  if (parts.length === 0) return String(err);
  if (parts.length === 1) return parts[0]!;
  // Keep outer context plus the deepest actionable root cause when there are intermediate wrappers.
  const first = parts[0]!;
  const deepest = parts[parts.length - 1]!;
  return `${first} (cause: ${deepest})`;
}

export interface ProviderInstanceEnvEntry {
  readonly name: string;
  readonly value: string;
  readonly sensitive: boolean;
}

/**
 * Returns default per-driver environment entries injected when constructing a provider instance.
 * Always respects explicit user overrides already present in `env`.
 */
export function defaultInstanceEnvForDriver(
  driverKind: string,
  env: NodeJS.ProcessEnv = process.env,
): Array<ProviderInstanceEnvEntry> {
  const entries: Array<ProviderInstanceEnvEntry> = [];
  if (driverKind === "claudeAgent") {
    // Claude Code 2.1.341+ disables TaskCreate/TaskUpdate/TaskList unless CLAUDE_CODE_ENABLE_TODO_TOOLS
    // is explicitly enabled, even though ClaudeAdapter supports and expects them (emitsTodoList: true).
    if (env.CLAUDE_CODE_ENABLE_TODO_TOOLS === undefined) {
      entries.push({
        name: "CLAUDE_CODE_ENABLE_TODO_TOOLS",
        value: "1",
        sensitive: false,
      });
    }
  }
  return entries;
}
