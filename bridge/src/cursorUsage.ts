import { execFile } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { DatabaseSync } from "node:sqlite";

import { discoverCursorApiKeyFromEnvFiles } from "./tuiProviderHost.ts";

const DEFAULT_CURSOR_DASHBOARD_ENDPOINT = "https://api2.cursor.sh";
const CURSOR_DASHBOARD_SERVICE = "aiserver.v1.DashboardService";
const CURSOR_DASHBOARD_TIMEOUT_MS = 10_000;
const MACOS_KEYCHAIN_TIMEOUT_MS = 2_500;
const EXCHANGED_TOKEN_TTL_MS = 10 * 60_000;

export interface CursorSpendModelRow {
  readonly model: string;
  readonly costUsd: number;
  readonly totalTokens: number;
}

export interface CursorSpendSummary {
  readonly planName: string | null;
  readonly teamName: string | null;
  readonly membershipType: string | null;
  readonly todayCostUsd: number;
  readonly monthCostUsd: number;
  readonly cycleStartIso: string | null;
  readonly cycleEndIso: string | null;
  readonly topModels: ReadonlyArray<CursorSpendModelRow>;
  readonly checkedAt: string;
}

export interface CursorUsageWindow {
  readonly id: string;
  readonly kind: "monthly";
  readonly label: string;
  readonly usedPercent: number;
  readonly resetsAt?: string;
  readonly windowDurationMins?: number;
}

export interface CursorDashboardUsageResult {
  readonly windows: ReadonlyArray<CursorUsageWindow>;
  readonly spend: CursorSpendSummary | null;
  readonly error: string | null;
  readonly tokenSource: string | null;
}

export interface CursorDashboardFetchOptions {
  readonly env?: NodeJS.ProcessEnv;
  readonly homeDir?: string;
  readonly platform?: NodeJS.Platform;
  readonly storedApiKey?: string | null | undefined;
  readonly apiEndpoint?: string | null | undefined;
  readonly nowMs?: number;
  readonly fetchImpl?: typeof fetch;
  readonly keychainReader?: ((service: string, account?: string) => Promise<string | null>) | undefined;
}

interface ExchangedTokenCacheEntry {
  readonly apiKey: string;
  readonly accessToken: string;
  readonly expiresAtMs: number;
}

interface ResolvedCursorToken {
  readonly token: string;
  readonly fromApiKey: boolean;
  readonly source: string;
}

let exchangedTokenCache: ExchangedTokenCacheEntry | null = null;

export function clearCursorDashboardTokenCache(): void {
  exchangedTokenCache = null;
}

export function formatUsdAmount(usd: number): string {
  const safe = Number.isFinite(usd) ? Math.max(0, usd) : 0;
  return `$${safe.toFixed(2)}`;
}

export function formatCursorSpendPill(spend: CursorSpendSummary | null | undefined): string | null {
  if (!spend) return null;
  if (!Number.isFinite(spend.todayCostUsd) && !Number.isFinite(spend.monthCostUsd)) return null;
  return `today ${formatUsdAmount(spend.todayCostUsd)} · month ${formatUsdAmount(spend.monthCostUsd)}`;
}

function toFiniteNumber(val: unknown): number {
  if (typeof val === "number") return Number.isFinite(val) ? val : 0;
  if (typeof val === "string" && val.trim().length > 0) {
    const parsed = Number(val);
    return Number.isFinite(parsed) ? parsed : 0;
  }
  return 0;
}

function toOptionalFiniteNumber(val: unknown): number | null {
  if (typeof val === "number") return Number.isFinite(val) ? val : null;
  if (typeof val === "string" && val.trim().length > 0) {
    const parsed = Number(val);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

function epochMillisToIso(val: unknown): string | null {
  const ms = toFiniteNumber(val);
  if (ms <= 0) return null;
  const d = new Date(ms);
  return Number.isNaN(d.getTime()) ? null : d.toISOString();
}

function clampPercent(val: number): number {
  if (!Number.isFinite(val)) return 0;
  return Math.max(0, Math.min(100, val));
}

function readCursorCliAuthJsonToken(
  env: NodeJS.ProcessEnv,
  homeDir: string,
  platform: NodeJS.Platform,
): { token: string; source: string } | null {
  const candidates: Array<string> = [];
  const cfgOverride = env.CURSOR_CONFIG_DIR?.trim();
  if (cfgOverride) {
    candidates.push(NodePath.join(cfgOverride, "auth.json"));
  }
  const xdgConfig = env.XDG_CONFIG_HOME?.trim() || NodePath.join(homeDir, ".config");
  candidates.push(NodePath.join(xdgConfig, "cursor", "auth.json"));
  candidates.push(NodePath.join(homeDir, ".cursor", "auth.json"));
  if (platform === "darwin") {
    candidates.push(
      NodePath.join(homeDir, "Library", "Application Support", "cursor", "auth.json"),
      NodePath.join(homeDir, "Library", "Application Support", "Cursor", "auth.json"),
    );
  }
  const seen = new Set<string>();
  for (const p of candidates) {
    const resolved = NodePath.resolve(p);
    if (seen.has(resolved)) continue;
    seen.add(resolved);
    try {
      const raw = NodeFS.readFileSync(resolved, "utf8");
      const parsed = JSON.parse(raw) as Record<string, unknown>;
      const tok =
        (typeof parsed.accessToken === "string" && parsed.accessToken.trim()) ||
        (typeof parsed.token === "string" && parsed.token.trim()) ||
        "";
      if (tok) return { token: tok, source: "auth.json" };
    } catch {
      // ignore missing/unreadable file
    }
  }
  return null;
}

/**
 * Reads Cursor Desktop's `cursorAuth/accessToken` from VS Code / Cursor globalStorage `state.vscdb`
 * in read-only mode (no macOS Keychain prompts).
 */
export function readCursorStateDbToken(
  env: NodeJS.ProcessEnv,
  homeDir: string,
  platform: NodeJS.Platform = process.platform,
): string | null {
  const candidates: Array<string> = [];
  if (platform === "darwin") {
    candidates.push(
      NodePath.join(
        homeDir,
        "Library",
        "Application Support",
        "Cursor",
        "User",
        "globalStorage",
        "state.vscdb",
      ),
    );
  } else {
    const xdgConfig = env.XDG_CONFIG_HOME?.trim() || NodePath.join(homeDir, ".config");
    candidates.push(
      NodePath.join(xdgConfig, "Cursor", "User", "globalStorage", "state.vscdb"),
    );
  }
  for (const dbPath of candidates) {
    try {
      const st = NodeFS.statSync(dbPath);
      if (!st.isFile() || st.size === 0) continue;
    } catch {
      continue;
    }
    let db: DatabaseSync | null = null;
    try {
      db = new DatabaseSync(dbPath, { readOnly: true });
      const row = db
        .prepare("SELECT value FROM ItemTable WHERE key = ? LIMIT 1")
        .get("cursorAuth/accessToken") as { value?: unknown } | undefined;
      if (row && typeof row.value === "string") {
        let tok = row.value.trim();
        if (tok.startsWith('"') && tok.endsWith('"') && tok.length >= 2) {
          try {
            const parsed = JSON.parse(tok) as unknown;
            if (typeof parsed === "string") tok = parsed.trim();
          } catch {}
        }
        if (tok) return tok;
      }
    } catch {
      // ignore locked/unreadable sqlite database
    } finally {
      try {
        db?.close();
      } catch {}
    }
  }
  return null;
}

function readMacOsKeychainSecret(service: string, account?: string): Promise<string | null> {
  return new Promise((resolve) => {
    const args = ["find-generic-password", "-s", service];
    if (account) args.push("-a", account);
    args.push("-w");
    execFile(
      "/usr/bin/security",
      args,
      { timeout: MACOS_KEYCHAIN_TIMEOUT_MS, maxBuffer: 64 * 1024 },
      (err, stdout) => {
        if (err) {
          resolve(null);
          return;
        }
        const trimmed = stdout.trim();
        resolve(trimmed.length > 0 ? trimmed : null);
      },
    );
  });
}

async function exchangeApiKeyForToken(
  apiKey: string,
  endpoint: string,
  fetchImpl: typeof fetch,
  nowMs: number,
  skipCache = false,
): Promise<{ token: string | null; status?: number; error?: string }> {
  if (endpoint !== DEFAULT_CURSOR_DASHBOARD_ENDPOINT) {
    return {
      token: null,
      error: "Cursor usage with an API key requires the default Cursor API endpoint.",
    };
  }
  if (
    !skipCache &&
    exchangedTokenCache &&
    exchangedTokenCache.apiKey === apiKey &&
    exchangedTokenCache.expiresAtMs > nowMs
  ) {
    return { token: exchangedTokenCache.accessToken };
  }
  try {
    const resp = await fetchImpl(`${endpoint}/auth/exchange_user_api_key`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "connect-protocol-version": "1",
        authorization: `Bearer ${apiKey}`,
        "x-cursor-client-type": "cli",
      },
      body: "{}",
      signal: AbortSignal.timeout(CURSOR_DASHBOARD_TIMEOUT_MS),
    });
    if (!resp.ok) {
      return {
        token: null,
        status: resp.status,
        error: `Cursor API key exchange returned HTTP ${resp.status}`,
      };
    }
    const body = (await resp.json()) as { accessToken?: unknown };
    const accessToken = typeof body?.accessToken === "string" ? body.accessToken.trim() : "";
    if (!accessToken) {
      return { token: null, error: "Cursor API key exchange returned no access token" };
    }
    exchangedTokenCache = {
      apiKey,
      accessToken,
      expiresAtMs: nowMs + EXCHANGED_TOKEN_TTL_MS,
    };
    return { token: accessToken };
  } catch (err) {
    return {
      token: null,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

async function resolveCursorBearerToken(opts: {
  readonly env: NodeJS.ProcessEnv;
  readonly homeDir: string;
  readonly platform: NodeJS.Platform;
  readonly storedApiKey?: string | null | undefined;
  readonly endpoint: string;
  readonly fetchImpl: typeof fetch;
  readonly nowMs: number;
  readonly skipExchangeCache?: boolean;
  readonly keychainReader?: ((service: string, account?: string) => Promise<string | null>) | undefined;
}): Promise<{ resolved: ResolvedCursorToken | null; error: string | null }> {
  let lastError: string | null = null;

  const direct = opts.env.CURSOR_AUTH_TOKEN?.trim();
  if (direct) {
    return { resolved: { token: direct, fromApiKey: false, source: "CURSOR_AUTH_TOKEN" }, error: null };
  }

  const apiKey =
    opts.env.CURSOR_API_KEY?.trim() ||
    opts.storedApiKey?.trim() ||
    discoverCursorApiKeyFromEnvFiles({
      env: opts.env,
      homeDir: opts.homeDir,
      platform: opts.platform,
    })?.apiKey ||
    "";
  if (apiKey) {
    const exchanged = await exchangeApiKeyForToken(
      apiKey,
      opts.endpoint,
      opts.fetchImpl,
      opts.nowMs,
      Boolean(opts.skipExchangeCache),
    );
    if (exchanged.token) {
      return { resolved: { token: exchanged.token, fromApiKey: true, source: "api_key" }, error: null };
    }
    if (exchanged.error) lastError = exchanged.error;
  }

  const cliToken = readCursorCliAuthJsonToken(opts.env, opts.homeDir, opts.platform);
  if (cliToken) {
    return { resolved: { token: cliToken.token, fromApiKey: false, source: cliToken.source }, error: null };
  }

  const stateDbToken = readCursorStateDbToken(opts.env, opts.homeDir, opts.platform);
  if (stateDbToken) {
    return { resolved: { token: stateDbToken, fromApiKey: false, source: "state.vscdb" }, error: null };
  }

  // On macOS, cursor-agent CLI stores its credentials in macOS Keychain by default.
  if (opts.platform === "darwin" || opts.keychainReader !== undefined) {
    const readKeychain = opts.keychainReader ?? readMacOsKeychainSecret;
    const kcAccess =
      (await readKeychain("cursor-access-token", "cursor-user").catch(() => null)) ||
      (await readKeychain("cursor-access-token").catch(() => null));
    if (kcAccess) {
      return {
        resolved: { token: kcAccess, fromApiKey: false, source: "macos-keychain:cursor-access-token" },
        error: null,
      };
    }
    const kcApiKey =
      (await readKeychain("cursor-api-key", "cursor-user").catch(() => null)) ||
      (await readKeychain("cursor-api-key").catch(() => null));
    if (kcApiKey) {
      const exchanged = await exchangeApiKeyForToken(
        kcApiKey,
        opts.endpoint,
        opts.fetchImpl,
        opts.nowMs,
        Boolean(opts.skipExchangeCache),
      );
      if (exchanged.token) {
        return {
          resolved: { token: exchanged.token, fromApiKey: true, source: "macos-keychain:cursor-api-key" },
          error: null,
        };
      }
      if (exchanged.error) lastError = exchanged.error;
    }
  }

  return {
    resolved: null,
    error: lastError ?? "No Cursor credentials found (run /login or set CURSOR_API_KEY).",
  };
}

class DashboardHttpStatusError extends Error {
  readonly status: number;
  constructor(status: number, method: string) {
    super(`Cursor dashboard ${method} returned HTTP ${status}`);
    this.status = status;
  }
}

async function callDashboardRpc(
  endpoint: string,
  token: string,
  method: string,
  payload: Record<string, unknown>,
  fetchImpl: typeof fetch,
): Promise<Record<string, unknown>> {
  const resp = await fetchImpl(`${endpoint}/${CURSOR_DASHBOARD_SERVICE}/${method}`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "connect-protocol-version": "1",
      authorization: `Bearer ${token}`,
      "x-cursor-client-type": "cli",
    },
    body: JSON.stringify(payload),
    signal: AbortSignal.timeout(CURSOR_DASHBOARD_TIMEOUT_MS),
  });
  if (!resp.ok) {
    throw new DashboardHttpStatusError(resp.status, method);
  }
  const parsed = (await resp.json()) as unknown;
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return {};
  }
  return parsed as Record<string, unknown>;
}

function parseAggregatedCostUsd(agg: Record<string, unknown>): number {
  const topCents = toFiniteNumber(agg.totalCostCents);
  if (topCents > 0) return Math.max(0, topCents) / 100;
  const rows = Array.isArray(agg.aggregations) ? agg.aggregations : [];
  let sumCents = 0;
  for (const row of rows) {
    if (!row || typeof row !== "object") continue;
    sumCents += Math.max(0, toFiniteNumber((row as Record<string, unknown>).totalCents));
  }
  return sumCents / 100;
}

function hasAggregatedUsageData(agg: Record<string, unknown>): boolean {
  if (toFiniteNumber(agg.totalCostCents) > 0) return true;
  return Array.isArray(agg.aggregations) && agg.aggregations.length > 0;
}

function parseTopModels(agg: Record<string, unknown>, limit = 5): Array<CursorSpendModelRow> {
  const rows = Array.isArray(agg.aggregations) ? agg.aggregations : [];
  const merged = new Map<string, { costCents: number; totalTokens: number }>();
  for (const raw of rows) {
    if (!raw || typeof raw !== "object") continue;
    const row = raw as Record<string, unknown>;
    const model =
      typeof row.modelIntent === "string" && row.modelIntent.trim() ? row.modelIntent.trim() : "cursor";
    const costCents = Math.max(0, toFiniteNumber(row.totalCents));
    const totalTokens =
      toFiniteNumber(row.inputTokens) +
      toFiniteNumber(row.outputTokens) +
      toFiniteNumber(row.cacheWriteTokens) +
      toFiniteNumber(row.cacheReadTokens);
    if (costCents <= 0 && totalTokens <= 0) continue;
    const prev = merged.get(model);
    if (prev) {
      prev.costCents += costCents;
      prev.totalTokens += totalTokens;
    } else {
      merged.set(model, { costCents, totalTokens });
    }
  }
  return Array.from(merged.entries())
    .map(([model, v]) => ({
      model,
      costUsd: v.costCents / 100,
      totalTokens: Math.round(v.totalTokens),
    }))
    .sort((a, b) => b.costUsd - a.costUsd || b.totalTokens - a.totalTokens)
    .slice(0, limit);
}

const CURSOR_PLAN_WINDOW_SPECS: ReadonlyArray<{
  readonly id: "totalPercentUsed" | "autoPercentUsed" | "apiPercentUsed";
  readonly label: string;
}> = [
  { id: "totalPercentUsed", label: "Plan" },
  { id: "autoPercentUsed", label: "Auto" },
  { id: "apiPercentUsed", label: "API" },
];

function parseCurrentPeriodWindows(periodUsage: Record<string, unknown>): Array<CursorUsageWindow> {
  const planUsage =
    periodUsage.planUsage && typeof periodUsage.planUsage === "object" && !Array.isArray(periodUsage.planUsage)
      ? (periodUsage.planUsage as Record<string, unknown>)
      : null;
  if (!planUsage) return [];

  const cycleStartMs = toFiniteNumber(periodUsage.billingCycleStart);
  const cycleEndMs = toFiniteNumber(periodUsage.billingCycleEnd);
  const resetsAt = epochMillisToIso(cycleEndMs) ?? undefined;
  const windowDurationMins =
    resetsAt && cycleStartMs > 0 && cycleEndMs > cycleStartMs
      ? Math.round((cycleEndMs - cycleStartMs) / 60_000)
      : undefined;

  const windows: Array<CursorUsageWindow> = [];
  for (const spec of CURSOR_PLAN_WINDOW_SPECS) {
    const pct = toOptionalFiniteNumber(planUsage[spec.id]);
    if (pct === null) continue;
    windows.push({
      id: spec.id,
      kind: "monthly",
      label: spec.label,
      usedPercent: clampPercent(pct),
      ...(resetsAt ? { resetsAt } : {}),
      ...(windowDurationMins && windowDurationMins > 0 ? { windowDurationMins } : {}),
    });
  }
  return windows;
}

function parseCurrentPeriodFallbackSpendUsd(periodUsage: Record<string, unknown>): number | null {
  const planUsage =
    periodUsage.planUsage && typeof periodUsage.planUsage === "object" && !Array.isArray(periodUsage.planUsage)
      ? (periodUsage.planUsage as Record<string, unknown>)
      : null;
  const spendLimitUsage =
    periodUsage.spendLimitUsage &&
    typeof periodUsage.spendLimitUsage === "object" &&
    !Array.isArray(periodUsage.spendLimitUsage)
      ? (periodUsage.spendLimitUsage as Record<string, unknown>)
      : null;

  const candidates = [
    planUsage?.totalSpend,
    planUsage?.includedSpend,
    spendLimitUsage?.individualUsed,
    spendLimitUsage?.pooledUsed,
  ];
  for (const raw of candidates) {
    const cents = toOptionalFiniteNumber(raw);
    if (cents !== null && cents >= 0) {
      return cents / 100;
    }
  }
  return null;
}

function resolveFallbackCycleStartMs(cycleEndMs: number, nowMs: number): number {
  if (cycleEndMs > 0 && cycleEndMs > nowMs - 45 * 86_400_000) {
    const d = new Date(cycleEndMs);
    const prevMonth = new Date(d.getTime());
    prevMonth.setUTCMonth(prevMonth.getUTCMonth() - 1);
    const candidate = prevMonth.getTime();
    if (Number.isFinite(candidate) && candidate > 0 && candidate <= nowMs) {
      return candidate;
    }
  }
  const now = new Date(nowMs);
  return new Date(now.getFullYear(), now.getMonth(), 1).getTime();
}

function extractTeams(teamsResp: Record<string, unknown>): Array<{ id: number; name: string | null }> {
  const rawTeams = Array.isArray(teamsResp.teams) ? teamsResp.teams : [];
  const out: Array<{ id: number; name: string | null }> = [];
  const seen = new Set<number>();
  for (const raw of rawTeams) {
    if (!raw || typeof raw !== "object") continue;
    const rec = raw as Record<string, unknown>;
    const id = toFiniteNumber(rec.id);
    if (id <= 0 || seen.has(id)) continue;
    seen.add(id);
    const name = typeof rec.name === "string" && rec.name.trim().length > 0 ? rec.name.trim() : null;
    out.push({ id, name });
  }
  return out;
}

/**
 * Fetches Cursor usage windows (`GetCurrentPeriodUsage`) and billing-cycle / today spend
 * (`GetMe`, `GetTeams`, `GetMonthlyBillingCycle`, `GetPlanInfo`, `GetAggregatedUsageEvents`)
 * from Cursor's `aiserver.v1.DashboardService` Connect RPCs.
 *
 * Works across Personal Pro/Ultra and Team/Enterprise accounts on both Linux and macOS.
 */
export async function fetchCursorDashboardUsage(
  opts: CursorDashboardFetchOptions = {},
): Promise<CursorDashboardUsageResult> {
  const env = opts.env ?? process.env;
  const homeDir = opts.homeDir ?? NodeOS.homedir();
  const platform = opts.platform ?? process.platform;
  const fetchImpl = opts.fetchImpl ?? fetch;
  const nowMs = opts.nowMs ?? Date.now();
  const endpoint = (
    opts.apiEndpoint?.trim() ||
    env.CURSOR_API_ENDPOINT?.trim() ||
    DEFAULT_CURSOR_DASHBOARD_ENDPOINT
  ).replace(/\/$/, "");

  const runWithToken = async (
    token: string,
    tokenSource: string,
  ): Promise<CursorDashboardUsageResult> => {
    let authStatusError: DashboardHttpStatusError | null = null;
    const softRpc = async (method: string): Promise<Record<string, unknown>> => {
      try {
        return await callDashboardRpc(endpoint, token, method, {}, fetchImpl);
      } catch (err) {
        if (err instanceof DashboardHttpStatusError && (err.status === 401 || err.status === 403)) {
          authStatusError ??= err;
        }
        return {};
      }
    };

    const [me, teamsResp, cycle, planResp, periodUsage] = await Promise.all([
      softRpc("GetMe"),
      softRpc("GetTeams"),
      softRpc("GetMonthlyBillingCycle"),
      softRpc("GetPlanInfo"),
      softRpc("GetCurrentPeriodUsage"),
    ]);

    const allMetaEmpty =
      Object.keys(me).length === 0 &&
      Object.keys(teamsResp).length === 0 &&
      Object.keys(cycle).length === 0 &&
      Object.keys(planResp).length === 0 &&
      Object.keys(periodUsage).length === 0;
    if (allMetaEmpty && authStatusError) {
      throw authStatusError;
    }

    const windows = parseCurrentPeriodWindows(periodUsage);
    if (windows.length > 0) {
      return { windows, spend: null, error: null, tokenSource };
    }

    const planInfo =
      planResp.planInfo && typeof planResp.planInfo === "object"
        ? (planResp.planInfo as Record<string, unknown>)
        : {};
    const planName =
      typeof planInfo.planName === "string" && planInfo.planName.trim().length > 0
        ? planInfo.planName.trim()
        : null;
    const teams = extractTeams(teamsResp);
    const meTeamId = toFiniteNumber(me.teamId);
    const primaryTeam =
      (meTeamId > 0 ? teams.find((t) => t.id === meTeamId) : undefined) ?? teams[0];
    const teamId = meTeamId > 0 ? meTeamId : (primaryTeam?.id ?? 0);
    const teamName =
      (typeof me.teamName === "string" && me.teamName.trim().length > 0 ? me.teamName.trim() : null) ??
      primaryTeam?.name ??
      null;
    const membershipType =
      typeof me.membershipType === "string" && me.membershipType.trim().length > 0
        ? me.membershipType.trim()
        : null;

    const cycleEndMs =
      toFiniteNumber(cycle.endDateEpochMillis) ||
      toFiniteNumber(cycle.billingCycleEnd) ||
      toFiniteNumber(periodUsage.billingCycleEnd) ||
      toFiniteNumber(planInfo.billingCycleEnd);
    const explicitCycleStartMs =
      toFiniteNumber(cycle.startDateEpochMillis) ||
      toFiniteNumber(cycle.billingCycleStart) ||
      toFiniteNumber(periodUsage.billingCycleStart) ||
      toFiniteNumber(planInfo.billingCycleStart);
    const cycleStartMs =
      explicitCycleStartMs > 0 ? explicitCycleStartMs : resolveFallbackCycleStartMs(cycleEndMs, nowMs);
    const cycleStartIso = epochMillisToIso(cycleStartMs);
    const cycleEndIso = epochMillisToIso(cycleEndMs);

    const userId = toFiniteNumber(me.userId);
    const todayStart = new Date(nowMs);
    todayStart.setHours(0, 0, 0, 0);
    const todayStartMs = Math.max(cycleStartMs, todayStart.getTime());

    // Build ordered scope candidates matching Cursor's DashboardService semantics:
    // - Team/Enterprise scope requires teamId (+ userId when known).
    // - Personal scope omits teamId and userId (with userId-only as last fallback).
    const scopeCandidates: Array<Record<string, unknown>> = [];
    if (teamId > 0) {
      scopeCandidates.push({
        teamId,
        ...(userId > 0 ? { userId } : {}),
      });
      // Additional teams if user belongs to more than one
      for (const t of teams) {
        if (t.id !== teamId) {
          scopeCandidates.push({
            teamId: t.id,
            ...(userId > 0 ? { userId } : {}),
          });
        }
      }
      scopeCandidates.push({});
    } else {
      scopeCandidates.push({});
      if (userId > 0) {
        scopeCandidates.push({ userId });
      }
    }

    let bestMonthAgg: Record<string, unknown> | null = null;
    let bestTodayAgg: Record<string, unknown> | null = null;
    let lastAggError: unknown = null;

    for (const scopeFields of scopeCandidates) {
      try {
        const [monthAgg, todayAgg] = await Promise.all([
          callDashboardRpc(
            endpoint,
            token,
            "GetAggregatedUsageEvents",
            {
              ...scopeFields,
              startDate: String(Math.round(cycleStartMs)),
              endDate: String(Math.round(nowMs)),
            },
            fetchImpl,
          ),
          callDashboardRpc(
            endpoint,
            token,
            "GetAggregatedUsageEvents",
            {
              ...scopeFields,
              startDate: String(Math.round(todayStartMs)),
              endDate: String(Math.round(nowMs)),
            },
            fetchImpl,
          ).catch((): Record<string, unknown> => ({})),
        ]);
        if (bestMonthAgg === null || hasAggregatedUsageData(monthAgg)) {
          bestMonthAgg = monthAgg;
          bestTodayAgg = todayAgg;
        }
        if (hasAggregatedUsageData(monthAgg)) {
          break;
        }
      } catch (err) {
        lastAggError = err;
        if (err instanceof DashboardHttpStatusError && (err.status === 401 || err.status === 403)) {
          authStatusError ??= err;
        }
      }
    }

    if (bestMonthAgg !== null) {
      return {
        windows: [],
        spend: {
          planName,
          teamName,
          membershipType,
          todayCostUsd: parseAggregatedCostUsd(bestTodayAgg ?? {}),
          monthCostUsd: parseAggregatedCostUsd(bestMonthAgg),
          cycleStartIso,
          cycleEndIso,
          topModels: parseTopModels(bestMonthAgg, 5),
          checkedAt: new Date(nowMs).toISOString(),
        },
        error: null,
        tokenSource,
      };
    }

    // Fallback: use spend cents from GetCurrentPeriodUsage if GetAggregatedUsageEvents failed.
    const fallbackMonthUsd = parseCurrentPeriodFallbackSpendUsd(periodUsage);
    if (fallbackMonthUsd !== null) {
      return {
        windows: [],
        spend: {
          planName,
          teamName,
          membershipType,
          todayCostUsd: 0,
          monthCostUsd: fallbackMonthUsd,
          cycleStartIso,
          cycleEndIso,
          topModels: [],
          checkedAt: new Date(nowMs).toISOString(),
        },
        error: null,
        tokenSource,
      };
    }

    if (authStatusError) {
      throw authStatusError;
    }

    const detail =
      lastAggError instanceof Error
        ? lastAggError.message
        : "Cursor dashboard API did not return usage data.";
    return { windows: [], spend: null, error: detail, tokenSource };
  };

  try {
    const { resolved, error: tokenErr } = await resolveCursorBearerToken({
      env,
      homeDir,
      platform,
      storedApiKey: opts.storedApiKey,
      endpoint,
      fetchImpl,
      nowMs,
      keychainReader: opts.keychainReader,
    });
    if (!resolved) {
      return { windows: [], spend: null, error: tokenErr, tokenSource: null };
    }
    try {
      return await runWithToken(resolved.token, resolved.source);
    } catch (err) {
      if (
        resolved.fromApiKey &&
        err instanceof DashboardHttpStatusError &&
        (err.status === 401 || err.status === 403)
      ) {
        clearCursorDashboardTokenCache();
        const refreshed = await resolveCursorBearerToken({
          env,
          homeDir,
          platform,
          storedApiKey: opts.storedApiKey,
          endpoint,
          fetchImpl,
          nowMs,
          skipExchangeCache: true,
          keychainReader: opts.keychainReader,
        });
        if (refreshed.resolved) {
          return await runWithToken(refreshed.resolved.token, refreshed.resolved.source);
        }
      }
      return {
        windows: [],
        spend: null,
        error: err instanceof Error ? err.message : String(err),
        tokenSource: resolved.source,
      };
    }
  } catch (err) {
    return {
      windows: [],
      spend: null,
      error: err instanceof Error ? err.message : String(err),
      tokenSource: null,
    };
  }
}
