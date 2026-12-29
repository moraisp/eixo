import { readTuiSettingsJson } from "./tuiProviderHost.ts";

export const RESUME_FALLBACK_PROMPT = "Continue where you left off.";

export const DEFAULT_AUTO_RESUME_MAX_RETRIES = 3;
export const MIN_AUTO_RESUME_MAX_RETRIES = 0;
export const MAX_AUTO_RESUME_MAX_RETRIES = 120;

export const DEFAULT_RETRY_BASE_DELAY_MS = 2_000;
export const MAX_RETRY_DELAY_MS = 60_000;
export const USAGE_LIMIT_RESET_BUFFER_MS = 2_000;
export const MAX_USAGE_LIMIT_WAIT_MS = 24 * 60 * 60 * 1000;

export interface TurnRecoveryConfig {
  readonly autoResumeOnError: boolean;
  readonly autoResumeMaxRetries: number;
  readonly autoResumeOnUsageLimit: boolean;
  readonly retryBaseDelayMs: number;
}

export interface TurnRecoveryConfigOverrides {
  readonly autoResumeOnError?: boolean | undefined;
  readonly autoResumeMaxRetries?: number | undefined;
  readonly autoResumeOnUsageLimit?: boolean | undefined;
  readonly retryBaseDelayMs?: number | undefined;
}

export interface TurnFailureInfo {
  readonly class?: string | null | undefined;
  readonly message?: string | null | undefined;
  readonly code?: string | null | undefined;
  readonly retryable?: boolean | null | undefined;
  readonly resetAt?: string | null | undefined;
}

export type TurnRecoveryKind = "usage_limit" | "transient_network" | "retryable_error";

export interface PendingRecoveryCheck {
  readonly kind: TurnRecoveryKind;
  readonly attempt: number;
  readonly resetAt: string | null;
}

/**
 * Checks whether an already-scheduled recovery attempt is still allowed under `config`.
 * Returns `null` when allowed, or the cancellation reason (`"disabled"` or `"budget_exceeded"`).
 */
export function pendingRecoveryCancellationReason(
  pending: PendingRecoveryCheck,
  config: TurnRecoveryConfig,
): "disabled" | "budget_exceeded" | null {
  if (pending.kind === "usage_limit") {
    if (!config.autoResumeOnUsageLimit) return "disabled";
    if (pending.resetAt === null) {
      if (config.autoResumeMaxRetries <= 0) return "disabled";
      if (pending.attempt > config.autoResumeMaxRetries) return "budget_exceeded";
    }
    return null;
  }
  if (!config.autoResumeOnError || config.autoResumeMaxRetries <= 0) {
    return "disabled";
  }
  if (pending.attempt > config.autoResumeMaxRetries) {
    return "budget_exceeded";
  }
  return null;
}

export type TurnRecoveryDecision =
  | {
      readonly action: "retry";
      readonly kind: TurnRecoveryKind;
      readonly delayMs: number;
      readonly retryAtMs: number;
      readonly attempt: number;
      readonly maxAttempts: number;
      readonly resetAt: string | null;
      readonly reopenRuntime: boolean;
      readonly reason: string;
      readonly message: string;
    }
  | {
      readonly action: "none";
      readonly reason: string;
    };

export function clampAutoResumeMaxRetries(raw: unknown): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) {
    return DEFAULT_AUTO_RESUME_MAX_RETRIES;
  }
  return Math.max(
    MIN_AUTO_RESUME_MAX_RETRIES,
    Math.min(MAX_AUTO_RESUME_MAX_RETRIES, Math.round(raw)),
  );
}

export function resolveTurnRecoveryConfig(
  configDir: string,
  overrides?: TurnRecoveryConfigOverrides | null,
): TurnRecoveryConfig {
  const cfg = readTuiSettingsJson(configDir);
  const autoResumeOnError =
    typeof overrides?.autoResumeOnError === "boolean"
      ? overrides.autoResumeOnError
      : typeof cfg.auto_resume_on_error === "boolean"
        ? cfg.auto_resume_on_error
        : true;
  const autoResumeMaxRetries =
    typeof overrides?.autoResumeMaxRetries === "number"
      ? clampAutoResumeMaxRetries(overrides.autoResumeMaxRetries)
      : clampAutoResumeMaxRetries(cfg.auto_resume_max_retries);
  const autoResumeOnUsageLimit =
    typeof overrides?.autoResumeOnUsageLimit === "boolean"
      ? overrides.autoResumeOnUsageLimit
      : typeof cfg.auto_resume_on_usage_limit === "boolean"
        ? cfg.auto_resume_on_usage_limit
        : true;
  const retryBaseDelayMs =
    typeof overrides?.retryBaseDelayMs === "number" &&
    Number.isFinite(overrides.retryBaseDelayMs) &&
    overrides.retryBaseDelayMs >= 0
      ? Math.min(MAX_RETRY_DELAY_MS, Math.round(overrides.retryBaseDelayMs))
      : DEFAULT_RETRY_BASE_DELAY_MS;

  return {
    autoResumeOnError,
    autoResumeMaxRetries,
    autoResumeOnUsageLimit,
    retryBaseDelayMs,
  };
}

const PERMANENT_ERROR_RE =
  /\b(unauthorized|forbidden|invalid[_ ]?api[_ ]?key|authentication failed|not logged in|invalid[_ ]?request|context[_ ]?length|prompt is too long|request too large|400 bad request|401|403|404|413|422)\b/i;

const TRANSIENT_NETWORK_RE =
  /\b(econnreset|econnrefused|etimedout|enotfound|eai_again|epipe|ehostunreach|enetunreach|socket hang up|fetch failed|network error|network issue|network changed|network is unreachable|no such host|connection closed|connection reset|connection lost|connection refused|stream closed|unexpected eof|eof before|tls handshake|broken pipe|timed out|timeout)\b/i;

const ANTIGRAVITY_NETWORK_ISSUE_BANNER_RE =
  /^(?:⚠\uFE0F?\s*)?There was a network issue connecting to the server, please try again\.$/;

/**
 * Matches Antigravity's standalone chat error banner emitted when a post-settle wakeup fails
 * without a `session/prompt` in flight (so upstream `watchPromptOutcome` never ran).
 */
export function isAntigravityNetworkIssueBanner(text: string): boolean {
  return ANTIGRAVITY_NETWORK_ISSUE_BANNER_RE.test(text.trim());
}

const TRANSIENT_SERVER_RE =
  /\b(502|503|504|529|bad gateway|service unavailable|gateway timeout|overloaded|temporarily unavailable|internal server error|try again later|rate[_ ]?limit|too many requests|429)\b/i;

export function isTransientNetworkMessage(message: string): boolean {
  const trimmed = message.trim();
  if (!trimmed || PERMANENT_ERROR_RE.test(trimmed)) return false;
  return TRANSIENT_NETWORK_RE.test(trimmed);
}

export function isTransientServerMessage(message: string): boolean {
  const trimmed = message.trim();
  if (!trimmed || PERMANENT_ERROR_RE.test(trimmed)) return false;
  return TRANSIENT_SERVER_RE.test(trimmed);
}

export function computeRetryBackoffMs(attemptIndex: number, baseDelayMs = DEFAULT_RETRY_BASE_DELAY_MS): number {
  if (baseDelayMs <= 0) return 0;
  const exp = Math.max(0, Math.min(8, Math.floor(attemptIndex)));
  return Math.min(MAX_RETRY_DELAY_MS, baseDelayMs * 2 ** exp);
}

/**
 * Inspects an error (including Effect `FiberFailure` / wrapped `ProviderAdapterTurnStartError`)
 * to determine whether the provider rejected native `resumeTurn` as unsupported.
 */
export function isResumeUnsupportedError(err: unknown): boolean {
  const visited = new Set<unknown>();
  const stack: Array<unknown> = [err];
  while (stack.length > 0) {
    const cur = stack.pop();
    if (cur == null || visited.has(cur)) continue;
    visited.add(cur);
    if (typeof cur === "string") {
      if (
        cur.includes("ProviderResumeUnsupportedError") ||
        cur.toLowerCase().includes("cannot resume without a new message")
      ) {
        return true;
      }
      continue;
    }
    if (typeof cur !== "object") continue;
    const obj = cur as Record<string | symbol, unknown>;
    if (obj._tag === "ProviderResumeUnsupportedError" || obj.name === "ProviderResumeUnsupportedError") {
      return true;
    }
    if (
      typeof obj.message === "string" &&
      (obj.message.includes("ProviderResumeUnsupportedError") ||
        obj.message.toLowerCase().includes("cannot resume without a new message"))
    ) {
      return true;
    }
    for (const key of ["cause", "error", "failure", "originalError"] as const) {
      if (obj[key] !== undefined) stack.push(obj[key]);
    }
    for (const sym of Object.getOwnPropertySymbols(obj)) {
      const val = obj[sym];
      if (val && typeof val === "object") stack.push(val);
    }
  }
  return false;
}

export function decideAutoRecovery(input: {
  readonly failure: TurnFailureInfo | null | undefined;
  readonly nowMs: number;
  readonly attempt: number;
  readonly lastUsageLimitResetAt?: string | null | undefined;
  readonly config: TurnRecoveryConfig;
}): TurnRecoveryDecision {
  const failure = input.failure;
  if (!failure) {
    return { action: "none", reason: "no_failure" };
  }

  const cls = (failure.class ?? "unknown").trim();
  const message = (failure.message ?? "").trim();

  if (cls === "permission_error" || cls === "validation_error") {
    return { action: "none", reason: `non_retryable_class:${cls}` };
  }

  // 1) Usage limit / quota reset timer recovery.
  if (cls === "usage_limit") {
    const resetAtRaw = typeof failure.resetAt === "string" ? failure.resetAt.trim() : "";
    const resetMs = resetAtRaw ? Date.parse(resetAtRaw) : Number.NaN;
    if (Number.isFinite(resetMs)) {
      if (!input.config.autoResumeOnUsageLimit) {
        return { action: "none", reason: "usage_limit_auto_resume_disabled" };
      }
      if (input.lastUsageLimitResetAt && input.lastUsageLimitResetAt === resetAtRaw) {
        return { action: "none", reason: "usage_limit_already_retried_window" };
      }
      const deltaMs = resetMs - input.nowMs;
      if (deltaMs <= 0) {
        // Already-expired resetAt on a fresh failure cannot start an immediate retry loop.
        return { action: "none", reason: "usage_limit_reset_in_past" };
      }
      if (deltaMs > MAX_USAGE_LIMIT_WAIT_MS) {
        return { action: "none", reason: "usage_limit_reset_too_far" };
      }
      const delayMs = deltaMs + USAGE_LIMIT_RESET_BUFFER_MS;
      return {
        action: "retry",
        kind: "usage_limit",
        delayMs,
        retryAtMs: input.nowMs + delayMs,
        attempt: 1,
        maxAttempts: 1,
        resetAt: resetAtRaw,
        reopenRuntime: false,
        reason: "usage_limit_reset",
        message: message || "Usage limit reached",
      };
    }

    // Short rate-limit without a concrete resetAt timestamp: retry with backoff if marked retryable.
    if (failure.retryable === true && input.config.autoResumeOnUsageLimit) {
      if (input.attempt >= input.config.autoResumeMaxRetries) {
        return { action: "none", reason: "max_retries_exhausted" };
      }
      const base = Math.max(input.config.retryBaseDelayMs, 5_000);
      const delayMs = computeRetryBackoffMs(input.attempt, base);
      return {
        action: "retry",
        kind: "usage_limit",
        delayMs,
        retryAtMs: input.nowMs + delayMs,
        attempt: input.attempt + 1,
        maxAttempts: input.config.autoResumeMaxRetries,
        resetAt: null,
        reopenRuntime: false,
        reason: "usage_limit_retryable",
        message: message || "Rate limit reached",
      };
    }

    return { action: "none", reason: "usage_limit_no_reset_time" };
  }

  // 2) Transient network / transport / retryable provider errors.
  if (!input.config.autoResumeOnError || input.config.autoResumeMaxRetries <= 0) {
    return { action: "none", reason: "auto_resume_on_error_disabled" };
  }
  if (failure.retryable === false) {
    return { action: "none", reason: "explicitly_non_retryable" };
  }
  if (input.attempt >= input.config.autoResumeMaxRetries) {
    return { action: "none", reason: "max_retries_exhausted" };
  }

  const isTransport = cls === "transport_error" || isTransientNetworkMessage(message);
  const isRetryableProvider = failure.retryable === true || isTransientServerMessage(message);

  if (!isTransport && !isRetryableProvider) {
    return { action: "none", reason: "non_transient_failure" };
  }

  const delayMs = computeRetryBackoffMs(input.attempt, input.config.retryBaseDelayMs);
  return {
    action: "retry",
    kind: isTransport ? "transient_network" : "retryable_error",
    delayMs,
    retryAtMs: input.nowMs + delayMs,
    attempt: input.attempt + 1,
    maxAttempts: input.config.autoResumeMaxRetries,
    resetAt: null,
    reopenRuntime: isTransport,
    reason: isTransport ? "transient_network" : "retryable_provider_error",
    message: message || (isTransport ? "Network connection interrupted" : "Transient provider error"),
  };
}

export type ResumeExecutionMode = "native" | "fallback";

export interface ResumeExecutorResult {
  readonly mode: ResumeExecutionMode;
  readonly nativeError?: string | undefined;
}

/**
 * Executes a clean native `resumeTurn` when supported by the runtime, automatically falling back
 * to `startTurn` with a concise continuation prompt when the runtime does not expose `resumeTurn`,
 * has pending handoff context, or rejects native resume with `ProviderResumeUnsupportedError`.
 */
export async function executeTurnResumeWithFallback(input: {
  readonly hasNativeResume: boolean;
  readonly mustPrompt?: boolean;
  readonly runNativeResume: () => Promise<void>;
  readonly runFallbackStart: () => Promise<void>;
}): Promise<ResumeExecutorResult> {
  if (input.hasNativeResume && !input.mustPrompt) {
    try {
      await input.runNativeResume();
      return { mode: "native" };
    } catch (err) {
      if (!isResumeUnsupportedError(err)) {
        throw err;
      }
      const nativeError = err instanceof Error ? err.message : String(err);
      await input.runFallbackStart();
      return { mode: "fallback", nativeError };
    }
  }
  await input.runFallbackStart();
  return { mode: "fallback" };
}
