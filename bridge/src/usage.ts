// What a session used and cost, and how much of a quota is left.
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { type ServerProviderUsageLimits } from "@t3tools/contracts";
import { parseRateTable, type RateTable } from "../../vendor/t3code/apps/server/src/usage/usagePricing.ts";
import { readJsonSafe, writeFileAtomic } from "./atomicFile.ts";
import { formatCursorSpendPill, type CursorDashboardUsageResult, type CursorSpendSummary } from "./cursorUsage.ts";
import { driverToOscApp } from "./tuiProviderHost.ts";
import { type NormalizedTokenUsage } from "./presenter.ts";

// Allowlist strictly official built-in provider quota APIs (no unofficial HTTP scraping).
export const SAFE_BUILTIN_USAGE_DRIVERS = new Set<string>(["antigravity", "codex", "claudeAgent", "cursor"]);
export const USAGE_SOURCE_LABELS: Record<string, string> = {
  antigravity: "agy usage --json (built-in)",
  codex: "codex account/rateLimits/read (built-in)",
  claudeAgent: "claude-agent-sdk (built-in)",
  cursor: "cursor dashboard API (built-in)",
};

export interface SessionUsageTotals {
  turns: number;
  inputTokens: number;
  cachedInputTokens: number;
  outputTokens: number;
  reasoningOutputTokens: number;
  estimatedCostUsd: number;
  cacheSavingsUsd: number;
  speedPremiumUsd: number;
  pricedTurns: number;
}

export function emptySessionUsage(): SessionUsageTotals {
  return {
    turns: 0,
    inputTokens: 0,
    cachedInputTokens: 0,
    outputTokens: 0,
    reasoningOutputTokens: 0,
    estimatedCostUsd: 0,
    cacheSavingsUsd: 0,
    speedPremiumUsd: 0,
    pricedTurns: 0,
  };
}

/**
 * Offline fallback LiteLLM-format rate table for common first-party models so cost & cache savings
 * display immediately without network calls (overridden if the upstream app's cached LiteLLM rate file is present).
 */
const BUILTIN_FALLBACK_RATES: Record<string, Record<string, number>> = {
  "anthropic/claude-opus-4-6": { input_cost_per_token: 5e-6, output_cost_per_token: 25e-6, cache_read_input_token_cost: 0.5e-6, cache_creation_input_token_cost: 6.25e-6, cache_creation_input_token_cost_above_1hr: 10e-6 },
  "anthropic/claude-opus-4-5": { input_cost_per_token: 5e-6, output_cost_per_token: 25e-6, cache_read_input_token_cost: 0.5e-6, cache_creation_input_token_cost: 6.25e-6, cache_creation_input_token_cost_above_1hr: 10e-6 },
  "anthropic/claude-opus-5-6": { input_cost_per_token: 5e-6, output_cost_per_token: 25e-6, cache_read_input_token_cost: 0.5e-6, cache_creation_input_token_cost: 6.25e-6, cache_creation_input_token_cost_above_1hr: 10e-6 },
  "anthropic/claude-opus-5-5": { input_cost_per_token: 5e-6, output_cost_per_token: 25e-6, cache_read_input_token_cost: 0.5e-6, cache_creation_input_token_cost: 6.25e-6, cache_creation_input_token_cost_above_1hr: 10e-6 },
  "anthropic/claude-sonnet-4-6": { input_cost_per_token: 3e-6, output_cost_per_token: 15e-6, cache_read_input_token_cost: 0.3e-6, cache_creation_input_token_cost: 3.75e-6, cache_creation_input_token_cost_above_1hr: 6e-6 },
  "anthropic/claude-sonnet-4-5": { input_cost_per_token: 3e-6, output_cost_per_token: 15e-6, cache_read_input_token_cost: 0.3e-6, cache_creation_input_token_cost: 3.75e-6, cache_creation_input_token_cost_above_1hr: 6e-6 },
  "anthropic/claude-sonnet-5-5": { input_cost_per_token: 3e-6, output_cost_per_token: 15e-6, cache_read_input_token_cost: 0.3e-6, cache_creation_input_token_cost: 3.75e-6, cache_creation_input_token_cost_above_1hr: 6e-6 },
  "anthropic/claude-haiku-4-5": { input_cost_per_token: 1e-6, output_cost_per_token: 5e-6, cache_read_input_token_cost: 0.1e-6, cache_creation_input_token_cost: 1.25e-6, cache_creation_input_token_cost_above_1hr: 2e-6 },
  "anthropic/claude-haiku-5-5": { input_cost_per_token: 1e-6, output_cost_per_token: 5e-6, cache_read_input_token_cost: 0.1e-6, cache_creation_input_token_cost: 1.25e-6, cache_creation_input_token_cost_above_1hr: 2e-6 },
  "openai/gpt-5.4": { input_cost_per_token: 2.5e-6, output_cost_per_token: 15e-6, cache_read_input_token_cost: 0.25e-6 },
  "openai/gpt-5.3-codex": { input_cost_per_token: 1.75e-6, output_cost_per_token: 14e-6, cache_read_input_token_cost: 0.175e-6 },
  "openai/gpt-5.2": { input_cost_per_token: 1.75e-6, output_cost_per_token: 14e-6, cache_read_input_token_cost: 0.175e-6 },
  "openai/gpt-5.1-codex-mini": { input_cost_per_token: 0.25e-6, output_cost_per_token: 2e-6, cache_read_input_token_cost: 0.025e-6 },
  "openai/gpt-5": { input_cost_per_token: 1.25e-6, output_cost_per_token: 10e-6, cache_read_input_token_cost: 0.125e-6 },
  "openai/gpt-5-mini": { input_cost_per_token: 0.25e-6, output_cost_per_token: 2e-6, cache_read_input_token_cost: 0.025e-6 },
  "openai/gpt-6.3-astra": { input_cost_per_token: 2.5e-6, output_cost_per_token: 15e-6, cache_read_input_token_cost: 0.25e-6 },
  "openai/gpt-6-luna": { input_cost_per_token: 0.25e-6, output_cost_per_token: 2e-6, cache_read_input_token_cost: 0.025e-6 },
  "gemini/gemini-2.5-pro": { input_cost_per_token: 1.25e-6, output_cost_per_token: 10e-6, cache_read_input_token_cost: 0.3125e-6 },
  "gemini/gemini-2.5-flash": { input_cost_per_token: 0.3e-6, output_cost_per_token: 2.5e-6, cache_read_input_token_cost: 0.075e-6 },
  "gemini/gemini-3-pro": { input_cost_per_token: 2e-6, output_cost_per_token: 12e-6, cache_read_input_token_cost: 0.2e-6 },
  "gemini/gemini-4-neon": { input_cost_per_token: 2e-6, output_cost_per_token: 12e-6, cache_read_input_token_cost: 0.2e-6 },
  "gemini/gemini-4-carbon": { input_cost_per_token: 1.25e-6, output_cost_per_token: 10e-6, cache_read_input_token_cost: 0.125e-6 },
  "gemini/gemini-4-argon": { input_cost_per_token: 0.3e-6, output_cost_per_token: 2.5e-6, cache_read_input_token_cost: 0.03e-6 },
};

let cachedPricingTable: RateTable | null = null;
export function loadPricingTable(runtimeDir: string): RateTable {
  if (cachedPricingTable) return cachedPricingTable;
  const merged: Record<string, unknown> = { ...BUILTIN_FALLBACK_RATES };
  const candidates = [
    NodePath.join(runtimeDir, "caches", "litellm-model-prices.json"),
    NodePath.join(NodeOS.homedir(), ".t3", "userdata", "usage-rates-cache.json"),
  ];
  for (const file of candidates) {
    try {
      const parsed = JSON.parse(NodeFS.readFileSync(file, "utf8")) as { document?: unknown } | Record<string, unknown>;
      const doc = parsed && typeof parsed === "object" && "document" in parsed && parsed.document && typeof parsed.document === "object"
        ? (parsed.document as Record<string, unknown>)
        : (parsed as Record<string, unknown>);
      if (doc && typeof doc === "object") {
        Object.assign(merged, doc);
        break;
      }
    } catch {}
  }
  cachedPricingTable = parseRateTable(merged);
  return cachedPricingTable;
}

export function computeQuotaPill(
  limits: ServerProviderUsageLimits | null | undefined,
  spend?: CursorSpendSummary | null,
): string | null {
  if (limits && limits.windows && limits.windows.length > 0) {
    const parts = limits.windows.slice(0, 2).map((w) => {
      const tag =
        w.kind === "session"
          ? "5h"
          : w.kind === "weekly"
            ? "week"
            : w.kind === "monthly"
              ? "month"
              : w.label.trim() || "limit";
      return `${tag} ${Math.round(w.usedPercent)}%`;
    });
    if (parts.length > 0) return parts.join(" · ");
  }
  return formatCursorSpendPill(spend);
}

export function effectiveLimitsWithCursorFallback(
  driverKind: string,
  limits: KnownLimits | null | undefined,
  cursorDashboard?: CursorDashboardUsageResult | null,
): KnownLimits | null | undefined {
  if (
    driverKind === "cursor" &&
    ((limits?.windows?.length ?? 0) === 0 || limits?.stale === true) &&
    cursorDashboard &&
    cursorDashboard.windows.length > 0
  ) {
    return {
      checkedAt: cursorDashboard.spend?.checkedAt ?? new Date().toISOString(),
      windows: cursorDashboard.windows.map((w) => ({
        id: w.id,
        kind: w.kind,
        label: w.label,
        usedPercent: w.usedPercent,
        ...(w.resetsAt ? { resetsAt: w.resetsAt } : {}),
        ...(w.windowDurationMins ? { windowDurationMins: w.windowDurationMins } : {}),
      })),
      stale: false,
    };
  }
  return limits;
}

/** `stale`: the harness said nothing now, so these are from before. */
type KnownLimits = ServerProviderUsageLimits & { readonly stale?: boolean };

/**
 * What each harness last said about its quota, also from before the daemon started: the endpoints
 * limit how often they answer, and a few starts in a row are enough to get nothing.
 */
export class LastKnownLimits {
  readonly #file: string;
  readonly #limits: Record<string, ServerProviderUsageLimits>;

  constructor(file: string) {
    this.#file = file;
    this.#limits = readJsonSafe<Record<string, ServerProviderUsageLimits>>(file) ?? {};
  }

  /** `live`, or when that says nothing, the last windows that are not over yet. */
  resolve(key: string, live: KnownLimits | null | undefined): KnownLimits | null | undefined {
    const before = this.#limits[key];
    if (live?.windows?.length) {
      this.#limits[key] = live;
      if (JSON.stringify(before?.windows) !== JSON.stringify(live.windows)) this.#save();
      return live;
    }
    if (live?.unavailable?.reason === "unsupported") return live;
    const windows = (before?.windows ?? []).filter((w) => {
      const end = w.resetsAt
        ? Date.parse(w.resetsAt)
        : Date.parse(before!.checkedAt) + (w.windowDurationMins ?? 24 * 60) * 60_000;
      return end > Date.now();
    });
    return windows.length > 0 ? { ...before!, windows, stale: true } : live;
  }

  /** After a sign-in or sign-out: another account has another quota. */
  forget(key: string): void {
    delete this.#limits[key];
    this.#save();
  }

  #save(): void {
    try {
      NodeFS.mkdirSync(NodePath.dirname(this.#file), { recursive: true, mode: 0o700 });
      writeFileAtomic(this.#file, JSON.stringify(this.#limits));
    } catch (err) {
      console.error("[eixo daemon] could not save the last known quota:", err);
    }
  }
}

export function serializeUsagePayload(
  driverKind: string,
  limits: KnownLimits | null | undefined,
  tokenUsage: NormalizedTokenUsage | null,
  sessionUsage?: SessionUsageTotals | null,
  cursorDashboard?: CursorDashboardUsageResult | null,
) {
  const effectiveLimits = effectiveLimitsWithCursorFallback(driverKind, limits, cursorDashboard);
  const windows = (effectiveLimits?.windows ?? []).map((w) => ({
    id: w.id,
    kind: w.kind,
    label: w.label,
    usedPercent: w.usedPercent,
    resetsAt: w.resetsAt ?? null,
    windowDurationMins: w.windowDurationMins ?? null,
  }));
  const spendSummary = cursorDashboard?.spend ?? null;
  const effectiveSpend = driverKind === "cursor" && windows.length === 0 ? spendSummary : null;
  const baseUnavailable = effectiveLimits?.unavailable ?? null;
  const unavailable =
    windows.length > 0 || effectiveSpend
      ? null
      : driverKind === "cursor" && cursorDashboard?.error && !baseUnavailable?.message
        ? {
            reason: baseUnavailable?.reason ?? "probeFailed",
            message: cursorDashboard.error,
          }
        : baseUnavailable;
  return {
    driver: driverKind,
    oscApp: driverToOscApp(driverKind),
    source: USAGE_SOURCE_LABELS[driverKind] ?? null,
    windows,
    stale: effectiveLimits?.stale === true,
    spend: effectiveSpend,
    quotaPill: computeQuotaPill(effectiveLimits, effectiveSpend),
    unavailable,
    tokenUsage: tokenUsage ?? null,
    ...(sessionUsage ? { sessionUsage: { ...sessionUsage } } : {}),
    checkedAt: effectiveSpend?.checkedAt ?? effectiveLimits?.checkedAt ?? new Date().toISOString(),
  };
}
