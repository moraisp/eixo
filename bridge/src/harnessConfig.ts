// Maps eixo's unified compaction, idle, and recovery settings onto each harness's own native
// configuration so eixo proxies native capabilities instead of disabling or reimplementing them.
import * as NodeFS from "node:fs";

import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";

import type * as ClaudeAdapterSupport from "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterSupport.ts";
import * as CodexAdapterSupport from "../../vendor/t3code/apps/server/src/orchestration-v2/Adapters/CodexAdapterSupport.ts";
import { AGENT_THREAD_ENV } from "../../vendor/t3code/apps/server/src/preview/PortScanner.ts";
import { readTuiSettingsJson, type TuiIdleCompactionMode } from "./tuiProviderHost.ts";

/**
 * How a harness performs background/auto compaction:
 * - `native_background`: the harness natively precomputes and swaps compaction in the background;
 *   eixo only configures the harness's own knobs (Claude, Codex, OpenCode 2.3.1+).
 * - `prepared_fallback`: the harness lacks native background compaction, so the upstream adapter prepares
 *   a compacted copy for it (Pi extension hook, OpenCode 1.x).
 * - `native_auto_only`: the harness has no background compaction; it auto-compacts natively, and
 *   eixo only runs between-turn `/compact` if the user explicitly set a lower target threshold.
 */
export type HarnessCompactionMode =
  | "native_background"
  | "prepared_fallback"
  | "native_auto_only";

export function compactionModeForDriver(
  driverKind: string,
  opts?: { readonly hasPrepareCompaction?: boolean },
): HarnessCompactionMode {
  switch (driverKind) {
    case "claudeAgent":
    case "codex":
      return "native_background";
    case "opencode":
      return opts?.hasPrepareCompaction ? "prepared_fallback" : "native_background";
    case "pi":
      return "prepared_fallback";
    default:
      return opts?.hasPrepareCompaction ? "prepared_fallback" : "native_auto_only";
  }
}

export function isNativeBackgroundCompactionDriver(
  driverKind: string,
  opts?: { readonly hasPrepareCompaction?: boolean },
): boolean {
  return compactionModeForDriver(driverKind, opts) === "native_background";
}

// Claude Code native compaction / recovery settings ------------------------------------------------

/** Claude Code's built-in auto-compact reserve below `autoCompactWindow` (see ClaudeAdapter.ts). */
const CLAUDE_AUTO_COMPACT_RESERVE_TOKENS = 33_000;
const CLAUDE_MIN_AUTO_COMPACT_WINDOW = 100_000;
const CLAUDE_MAX_AUTO_COMPACT_WINDOW = 1_000_000;

export interface ClaudeNativeSettingsInput {
  readonly backgroundCompactionEnabled: boolean;
  /** Explicit user target percentage (20..95), or null to use Claude's own model-tuned default. */
  readonly autoCompactPercent: number | null;
  /** Explicit token threshold override (tests/E2E), or null. */
  readonly autoCompactTokens?: number | null;
  /** Known model context window in tokens, if available. */
  readonly contextWindow?: number | null;
  readonly idleCompactionMode: TuiIdleCompactionMode;
  readonly autoResumeOnUsageLimit: boolean;
}

export type ServerIdleCompactionMode = "off" | "onReturn" | "beforeCacheExpires";

/** Maps eixo's unified `idle_compaction_mode` to upstream `ServerSettings.idleCompaction`. */
export function toServerIdleCompaction(mode: TuiIdleCompactionMode): ServerIdleCompactionMode {
  switch (mode) {
    case "off":
      return "off";
    case "before_cache_expires":
      return "beforeCacheExpires";
    default:
      return "onReturn";
  }
}

/**
 * Translates an explicit eixo compaction target into Claude Code's native `autoCompactWindow`
 * (tokens in `[100_000, min(contextWindow, 1_000_000)]`). Returns `undefined` when the user left
 * the threshold on `auto` (`null`), leaving Claude's own model-tuned default in force.
 */
export function claudeAutoCompactWindowTokens(input: ClaudeNativeSettingsInput): number | undefined {
  const maxWin =
    input.contextWindow && input.contextWindow > 0
      ? Math.min(CLAUDE_MAX_AUTO_COMPACT_WINDOW, Math.round(input.contextWindow))
      : CLAUDE_MAX_AUTO_COMPACT_WINDOW;
  if (input.autoCompactTokens != null && input.autoCompactTokens > 0) {
    return Math.min(
      maxWin,
      Math.max(
        CLAUDE_MIN_AUTO_COMPACT_WINDOW,
        Math.round(input.autoCompactTokens + CLAUDE_AUTO_COMPACT_RESERVE_TOKENS),
      ),
    );
  }
  if (input.autoCompactPercent != null && input.contextWindow && input.contextWindow > 0) {
    const targetTokens = Math.round((input.contextWindow * input.autoCompactPercent) / 100);
    return Math.min(
      maxWin,
      Math.max(CLAUDE_MIN_AUTO_COMPACT_WINDOW, targetTokens + CLAUDE_AUTO_COMPACT_RESERVE_TOKENS),
    );
  }
  return undefined;
}

export type ClaudeNativeFlagSettings = {
  readonly precomputeCompactionEnabled: boolean;
  readonly idleCompaction: boolean;
  readonly autoContinueAtUsageLimit: boolean;
  readonly autoCompactWindow?: number;
};

/** Claude Code flag settings proxied from eixo's unified configuration. */
export function buildClaudeFlagSettings(
  input: ClaudeNativeSettingsInput,
): ClaudeNativeFlagSettings {
  const autoCompactWindow = claudeAutoCompactWindowTokens(input);
  return {
    precomputeCompactionEnabled: input.backgroundCompactionEnabled,
    // Claude Code's `idleCompaction` defaults to true; only enable automatic idle compaction when
    // the user selects `before_cache_expires` (`on_return` only warns; `off` disables it).
    idleCompaction: input.idleCompactionMode === "before_cache_expires",
    autoContinueAtUsageLimit: input.autoResumeOnUsageLimit,
    ...(autoCompactWindow !== undefined ? { autoCompactWindow } : {}),
  };
}

type ClaudeQuerySettings = ClaudeAdapterSupport.ClaudeAgentSdkQueryOpenInput["options"]["settings"];
type ClaudeSettingsObject = Exclude<ClaudeQuerySettings, string | undefined>;

export function parseClaudeSettingsObject(settings: ClaudeQuerySettings): ClaudeSettingsObject {
  if (settings === undefined) return {};
  if (typeof settings !== "string") return { ...settings };
  const json = settings.trim().startsWith("{") ? settings : NodeFS.readFileSync(settings, "utf8");
  return { ...(JSON.parse(json) as ClaudeSettingsObject) };
}

/**
 * Merges eixo's unified native Claude settings into a query's `options.settings`.
 * When an explicit `autoCompactWindow` is configured, also sets `env.CLAUDE_CODE_AUTO_COMPACT_WINDOW`
 * because Claude Code ranks that env var above settings files.
 */
export function mergeClaudeNativeSettings(
  settings: ClaudeQuerySettings,
  input: ClaudeNativeSettingsInput,
): ClaudeSettingsObject {
  const base = parseClaudeSettingsObject(settings);
  const flags = buildClaudeFlagSettings(input);
  const autoCompactWindow = flags.autoCompactWindow;
  const baseEnv =
    base.env && typeof base.env === "object" && !Array.isArray(base.env)
      ? { ...(base.env as Record<string, string>) }
      : undefined;
  const nextEnv =
    autoCompactWindow !== undefined
      ? { ...(baseEnv ?? {}), CLAUDE_CODE_AUTO_COMPACT_WINDOW: String(autoCompactWindow) }
      : baseEnv;
  return {
    ...base,
    ...flags,
    ...(nextEnv !== undefined ? { env: nextEnv } : {}),
  };
}

// Codex native compaction settings ----------------------------------------------------------------

export interface CodexNativeCompactionInput {
  readonly backgroundCompactionEnabled: boolean;
  /** Explicit user target percentage (20..95), or null to use Codex's own model-tuned default. */
  readonly autoCompactPercent: number | null;
  /** Explicit token threshold override (tests/E2E), or null. */
  readonly autoCompactTokens?: number | null;
  /** Known model context window in tokens, if available. */
  readonly contextWindow?: number | null;
}

export function codexAutoCompactTokenLimit(input: CodexNativeCompactionInput): number | undefined {
  if (input.autoCompactTokens != null && input.autoCompactTokens > 0) {
    return Math.round(input.autoCompactTokens);
  }
  if (input.autoCompactPercent != null && input.contextWindow && input.contextWindow > 0) {
    return Math.max(1_000, Math.round((input.contextWindow * input.autoCompactPercent) / 100));
  }
  return undefined;
}

/**
 * Applies eixo's unified compaction config onto a Codex `thread/start`, `thread/resume`, or
 * `thread/fork` `config` record without disabling Codex's native async compaction.
 */
export function applyCodexCompactionConfig(
  config: Readonly<Record<string, unknown>> | undefined,
  input: CodexNativeCompactionInput,
): Record<string, unknown> {
  const next: Record<string, unknown> = { ...(config ?? {}) };
  if (!input.backgroundCompactionEnabled) {
    next["features.async_compaction"] = false;
  } else {
    const existing = next["features.async_compaction"];
    const existingTable =
      existing && typeof existing === "object" && !Array.isArray(existing)
        ? (existing as Record<string, unknown>)
        : {};
    const thresholdPercent =
      input.autoCompactPercent != null
        ? Math.max(
            20,
            Math.min(90, Math.min(input.autoCompactPercent - 5, Math.round(input.autoCompactPercent * 0.9))),
          )
        : typeof existingTable.model_async_compact_threshold_percent === "number"
          ? existingTable.model_async_compact_threshold_percent
          : 85;
    next["features.async_compaction"] = {
      ...existingTable,
      enabled: true,
      model_async_compact_threshold_percent: thresholdPercent,
    };
    next["suppress_unstable_features_warning"] = true;
  }
  const limit = codexAutoCompactTokenLimit(input);
  if (limit !== undefined) {
    next.model_auto_compact_token_limit = limit;
  } else if ("model_auto_compact_token_limit" in next) {
    delete next.model_auto_compact_token_limit;
  }
  return next;
}

const CODEX_THREAD_ENV_KEY = `shell_environment_policy.set.${AGENT_THREAD_ENV}`;

export interface CodexClientFactoryHooks {
  readonly getConfig: (threadId: string) => CodexNativeCompactionInput | null;
  /** By Codex's own thread id: all sessions share one app-server, and `turn/start` has no other. */
  readonly getRuleEntries?: (nativeThreadId: string) => Readonly<Record<string, unknown>> | null;
  /** Folders with skills besides Codex's own. They count for all sessions. */
  readonly skillRoots?: ReadonlyArray<string>;
}

/** Rewrites Codex `thread/start`, `thread/resume`, `thread/fork`, and `turn/start` params with session config/rules. */
export function rewriteCodexRequestParams(
  method: string,
  params: unknown,
  openThreadId: string,
  hooks: CodexClientFactoryHooks,
): unknown {
  if (method === "turn/start" && params && typeof params === "object") {
    const turn = params as { readonly threadId?: unknown; readonly additionalContext?: object };
    const entries = hooks.getRuleEntries?.(String(turn.threadId));
    return entries && Object.keys(entries).length > 0
      ? { ...turn, additionalContext: { ...turn.additionalContext, ...entries } }
      : params;
  }
  if (
    (method !== "thread/start" && method !== "thread/resume" && method !== "thread/fork") ||
    !params ||
    typeof params !== "object"
  ) {
    return params;
  }
  const rec = params as Record<string, unknown>;
  const rawCfg =
    rec.config && typeof rec.config === "object" && !Array.isArray(rec.config)
      ? (rec.config as Record<string, unknown>)
      : undefined;
  const explicitThreadId =
    typeof rawCfg?.[CODEX_THREAD_ENV_KEY] === "string"
      ? (rawCfg[CODEX_THREAD_ENV_KEY] as string)
      : null;
  // Metadata-only child/thread reads pass `excludeTurns: true`; never inherit Session 1's config.
  if (rec.excludeTurns === true && explicitThreadId === null) return params;
  const envThreadId = explicitThreadId ?? openThreadId;
  const cfg = hooks.getConfig(envThreadId);
  if (!cfg) return params;
  return { ...rec, config: applyCodexCompactionConfig(rawCfg, cfg) };
}

/**
 * Wraps `CodexAppServerClientFactory` so every `thread/start`, `thread/resume`, and `thread/fork`
 * (on both `client.request` and `client.raw.request`) carries the session's unified Codex
 * compaction config (`features.async_compaction` and `model_auto_compact_token_limit`), and every
 * `turn/start` the session's rules. Codex adds only entries that it does not have yet. A new
 * app-server is told of `skillRoots`; one that does not know the request goes on without them.
 */
export function makeCodexClientFactoryLayer(hooks: CodexClientFactoryHooks) {
  return Layer.effect(
    CodexAdapterSupport.CodexAppServerClientFactory,
    Effect.map(CodexAdapterSupport.CodexAppServerClientFactory, (factory) =>
      CodexAdapterSupport.CodexAppServerClientFactory.of({
        open: (openInput) =>
          Effect.map(factory.open(openInput), (client) => {
            const baseRequest = client.request.bind(client) as (
              m: string,
              p: unknown,
            ) => Effect.Effect<unknown, unknown>;
            const wrappedRequest = ((method: string, params: unknown) =>
              baseRequest(method, rewriteCodexRequestParams(method, params, openInput.threadId, hooks))) as typeof client.request;
            const baseRawRequest = client.raw.request.bind(client.raw) as (
              m: string,
              p: unknown,
            ) => Effect.Effect<unknown, unknown>;
            const wrappedRawRequest = ((method: string, params: unknown) =>
              baseRawRequest(method, rewriteCodexRequestParams(method, params, openInput.threadId, hooks))) as typeof client.raw.request;
            const { skillRoots } = hooks;
            const baseNotify = client.notify.bind(client) as (m: string, p: unknown) => Effect.Effect<void, unknown>;
            const wrappedNotify = ((method: string, params: unknown) => {
              const sent = baseNotify(method, params);
              return method === "initialized" && skillRoots
                ? Effect.andThen(
                    sent,
                    Effect.ignore(baseRawRequest("skills/extraRoots/set", { extraRoots: skillRoots })),
                  )
                : sent;
            }) as typeof client.notify;
            return {
              ...client,
              request: wrappedRequest,
              notify: wrappedNotify,
              raw: { ...client.raw, request: wrappedRawRequest },
            };
          }),
      }),
    ),
  ).pipe(Layer.provide(CodexAdapterSupport.layerAppServerClientFactory));
}

// OpenCode native background compaction setting ---------------------------------------------------

/**
 * Resolves OpenCode's `backgroundCompaction` setting from eixo's `settings.json` (default `true`).
 * Used by `ServerSettings.backgroundCompactionEnabled`, so OpenCode 2.3.1+'s native
 * `compaction.background` follows eixo's unified toggle.
 */
export function resolveOpenCodeBackgroundCompaction(configDir: string): boolean {
  const cfg = readTuiSettingsJson(configDir);
  const byHarness = cfg.compaction;
  if (byHarness && typeof byHarness === "object" && !Array.isArray(byHarness)) {
    const entry = (byHarness as Record<string, unknown>).opencode;
    if (entry && typeof entry === "object" && !Array.isArray(entry)) {
      const val = (entry as Record<string, unknown>).backgroundCompaction;
      if (typeof val === "boolean") return val;
    }
  }
  return true;
}
