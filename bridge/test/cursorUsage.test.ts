import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";

import {
  clearCursorDashboardTokenCache,
  fetchCursorDashboardUsage,
  formatCursorSpendPill,
  formatUsdAmount,
  readCursorStateDbToken,
} from "../src/cursorUsage.ts";

test("fetchCursorDashboardUsage exchanges API key and computes Enterprise today/month spend + top models", async () => {
  clearCursorDashboardTokenCache();
  const calls: Array<{ url: string; auth: string | null; body: Record<string, unknown> }> = [];
  const fakeFetch: typeof fetch = async (input, init) => {
    const url = String(input);
    const headers = new Headers(init?.headers);
    const body = init?.body ? (JSON.parse(String(init.body)) as Record<string, unknown>) : {};
    calls.push({ url, auth: headers.get("authorization"), body });

    if (url.endsWith("/auth/exchange_user_api_key")) {
      return new Response(JSON.stringify({ accessToken: "tok_live_123" }), { status: 200 });
    }
    if (url.endsWith("/GetMe")) {
      return new Response(
        JSON.stringify({
          userId: 42,
          teamId: 9001,
          teamName: "Acme Engineering",
          membershipType: "enterprise",
        }),
        { status: 200 },
      );
    }
    if (url.endsWith("/GetMonthlyBillingCycle")) {
      return new Response(
        JSON.stringify({
          startDateEpochMillis: "1796083200000",
          endDateEpochMillis: "1798761600000",
        }),
        { status: 200 },
      );
    }
    if (url.endsWith("/GetPlanInfo")) {
      return new Response(
        JSON.stringify({
          planInfo: {
            planName: "Enterprise",
            price: "Custom",
            billingCycleEnd: "1798761600000",
          },
        }),
        { status: 200 },
      );
    }
    if (url.endsWith("/GetAggregatedUsageEvents")) {
      const start = Number(body.startDate);
      if (start === 1796083200000) {
        return new Response(
          JSON.stringify({
            totalCostCents: 57878.73,
            aggregations: [
              {
                modelIntent: "claude-opus-5-5-high",
                inputTokens: "1000000",
                outputTokens: "500000",
                cacheWriteTokens: "0",
                cacheReadTokens: "2000000",
                totalCents: 19780.98,
              },
              {
                modelIntent: "gemini-4-neon-medium",
                inputTokens: "2000000",
                outputTokens: "300000",
                cacheWriteTokens: "0",
                cacheReadTokens: "5000000",
                totalCents: 21050.0,
              },
            ],
          }),
          { status: 200 },
        );
      }
      return new Response(
        JSON.stringify({
          totalCostCents: 6579.61,
          aggregations: [],
        }),
        { status: 200 },
      );
    }
    return new Response("not found", { status: 404 });
  };

  const nowMs = Date.UTC(2026, 11, 23, 18, 0, 0);
  const { spend } = await fetchCursorDashboardUsage({
    env: { CURSOR_API_KEY: "key_test_abc" },
    homeDir: "/nonexistent-home-dir",
    nowMs,
    fetchImpl: fakeFetch,
  });

  assert.ok(spend);
  assert.equal(spend.planName, "Enterprise");
  assert.equal(spend.teamName, "Acme Engineering");
  assert.equal(spend.membershipType, "enterprise");
  assert.equal(formatUsdAmount(spend.todayCostUsd), "$65.80");
  assert.equal(formatUsdAmount(spend.monthCostUsd), "$578.79");
  assert.equal(formatCursorSpendPill(spend), "today $65.80 · month $578.79");
  assert.equal(spend.cycleStartIso, new Date(1796083200000).toISOString());
  assert.equal(spend.cycleEndIso, new Date(1798761600000).toISOString());
  assert.equal(spend.topModels.length, 2);
  assert.equal(spend.topModels[0]?.model, "gemini-4-neon-medium");
  assert.equal(spend.topModels[0]?.totalTokens, 7_300_000);
  assert.equal(spend.topModels[1]?.model, "claude-opus-5-5-high");

  const aggCalls = calls.filter((c) => c.url.endsWith("/GetAggregatedUsageEvents"));
  assert.equal(aggCalls.length, 2);
  for (const c of aggCalls) {
    assert.equal(c.auth, "Bearer tok_live_123");
    assert.equal(c.body.teamId, 9001);
    assert.equal(c.body.userId, 42);
  }
});

test("fetchCursorDashboardUsage refuses API-key exchange against custom endpoints and returns null when unauthenticated", async () => {
  clearCursorDashboardTokenCache();
  let fetchCalled = false;
  const fakeFetch: typeof fetch = async () => {
    fetchCalled = true;
    return new Response("{}", { status: 200 });
  };

  const { spend: customEp } = await fetchCursorDashboardUsage({
    env: { CURSOR_API_KEY: "key_test_abc", CURSOR_API_ENDPOINT: "https://proxy.example.com" },
    homeDir: "/nonexistent-home-dir",
    fetchImpl: fakeFetch,
  });
  assert.equal(customEp, null);
  assert.equal(fetchCalled, false);

  const { spend: unauth } = await fetchCursorDashboardUsage({
    env: {},
    homeDir: "/nonexistent-home-dir",
    platform: "linux",
    fetchImpl: fakeFetch,
  });
  assert.equal(unauth, null);
  assert.equal(fetchCalled, false);
});

test("fetchCursorDashboardUsage discovers macOS Cursor state.vscdb token and returns plan percentage windows", async () => {
  clearCursorDashboardTokenCache();
  const tmpHome = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_mac_vscdb_"));
  try {
    const storageDir = NodePath.join(
      tmpHome,
      "Library",
      "Application Support",
      "Cursor",
      "User",
      "globalStorage",
    );
    NodeFS.mkdirSync(storageDir, { recursive: true });
    const dbPath = NodePath.join(storageDir, "state.vscdb");
    const db = new DatabaseSync(dbPath);
    db.exec("CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT)");
    db.prepare("INSERT INTO ItemTable VALUES (?, ?)").run("cursorAuth/accessToken", "mac_vscdb_jwt_tok");
    db.close();

    assert.equal(readCursorStateDbToken({}, tmpHome, "darwin"), "mac_vscdb_jwt_tok");

    let seenAuth: string | null = null;
    const fakeFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      seenAuth = new Headers(init?.headers).get("authorization");
      if (url.endsWith("/GetCurrentPeriodUsage")) {
        return new Response(
          JSON.stringify({
            billingCycleStart: "1796083200000",
            billingCycleEnd: "1798761600000",
            planUsage: {
              totalPercentUsed: 42.5,
              autoPercentUsed: 18,
              apiPercentUsed: 61,
            },
          }),
          { status: 200 },
        );
      }
      return new Response("{}", { status: 200 });
    };

    const res = await fetchCursorDashboardUsage({
      env: {},
      homeDir: tmpHome,
      platform: "darwin",
      fetchImpl: fakeFetch,
    });
    assert.equal(seenAuth, "Bearer mac_vscdb_jwt_tok");
    assert.equal(res.tokenSource, "state.vscdb");
    assert.equal(res.error, null);
    assert.equal(res.spend, null);
    assert.equal(res.windows.length, 3);
    assert.equal(res.windows[0]?.id, "totalPercentUsed");
    assert.equal(res.windows[0]?.usedPercent, 42.5);
    assert.equal(res.windows[1]?.id, "autoPercentUsed");
    assert.equal(res.windows[2]?.id, "apiPercentUsed");
  } finally {
    NodeFS.rmSync(tmpHome, { recursive: true, force: true });
  }
});

test("fetchCursorDashboardUsage discovers macOS Keychain cursor-access-token and handles GetTeams + missing billing cycle", async () => {
  clearCursorDashboardTokenCache();
  const aggBodies: Array<Record<string, unknown>> = [];
  const fakeFetch: typeof fetch = async (input, init) => {
    const url = String(input);
    const body = init?.body ? (JSON.parse(String(init.body)) as Record<string, unknown>) : {};
    if (url.endsWith("/GetMe")) {
      // GetMe omits teamId (matches real Cursor API behavior for some team accounts)
      return new Response(JSON.stringify({ userId: 77 }), { status: 200 });
    }
    if (url.endsWith("/GetTeams")) {
      return new Response(
        JSON.stringify({ teams: [{ id: 555, name: "Mac Team" }] }),
        { status: 200 },
      );
    }
    if (url.endsWith("/GetMonthlyBillingCycle")) {
      // Simulate endpoint failing / returning empty
      return new Response("not found", { status: 404 });
    }
    if (url.endsWith("/GetPlanInfo")) {
      return new Response(JSON.stringify({ planInfo: { planName: "Teams" } }), { status: 200 });
    }
    if (url.endsWith("/GetCurrentPeriodUsage")) {
      return new Response(JSON.stringify({ billingCycleStart: "1796083200000" }), { status: 200 });
    }
    if (url.endsWith("/GetAggregatedUsageEvents")) {
      aggBodies.push(body);
      const start = Number(body.startDate);
      if (start === 1796083200000) {
        return new Response(JSON.stringify({ totalCostCents: 12345, aggregations: [] }), { status: 200 });
      }
      return new Response(JSON.stringify({ totalCostCents: 890, aggregations: [] }), { status: 200 });
    }
    return new Response("{}", { status: 200 });
  };

  const nowMs = Date.UTC(2026, 11, 23, 18, 0, 0);
  const res = await fetchCursorDashboardUsage({
    env: {},
    homeDir: "/nonexistent-home-dir",
    platform: "darwin",
    nowMs,
    fetchImpl: fakeFetch,
    keychainReader: async (service) => (service === "cursor-access-token" ? "kc_tok_xyz" : null),
  });

  assert.equal(res.error, null);
  assert.equal(res.tokenSource, "macos-keychain:cursor-access-token");
  assert.ok(res.spend);
  assert.equal(res.spend.teamName, "Mac Team");
  assert.equal(res.spend.planName, "Teams");
  assert.equal(formatUsdAmount(res.spend.monthCostUsd), "$123.45");
  assert.equal(formatUsdAmount(res.spend.todayCostUsd), "$8.90");
  assert.equal(aggBodies.length, 2);
  assert.equal(aggBodies[0]?.teamId, 555);
  assert.equal(aggBodies[0]?.userId, 77);
});

test("fetchCursorDashboardUsage uses personal scope (no userId) when no team and falls back to calendar month", async () => {
  clearCursorDashboardTokenCache();
  const aggBodies: Array<Record<string, unknown>> = [];
  const fakeFetch: typeof fetch = async (input, init) => {
    const url = String(input);
    const body = init?.body ? (JSON.parse(String(init.body)) as Record<string, unknown>) : {};
    if (url.endsWith("/GetMe")) {
      return new Response(JSON.stringify({ userId: 88 }), { status: 200 });
    }
    if (url.endsWith("/GetTeams")) {
      return new Response(JSON.stringify({ teams: [] }), { status: 200 });
    }
    if (url.endsWith("/GetMonthlyBillingCycle")) {
      return new Response("{}", { status: 200 });
    }
    if (url.endsWith("/GetAggregatedUsageEvents")) {
      aggBodies.push(body);
      return new Response(JSON.stringify({ totalCostCents: 4200, aggregations: [] }), { status: 200 });
    }
    return new Response("{}", { status: 200 });
  };

  const res = await fetchCursorDashboardUsage({
    env: { CURSOR_AUTH_TOKEN: "direct_tok" },
    homeDir: "/nonexistent-home-dir",
    platform: "darwin",
    nowMs: Date.UTC(2026, 11, 23, 18, 0, 0),
    fetchImpl: fakeFetch,
  });

  assert.equal(res.error, null);
  assert.ok(res.spend);
  assert.equal(formatUsdAmount(res.spend.monthCostUsd), "$42.00");
  assert.equal(aggBodies[0]?.teamId, undefined);
  assert.equal(aggBodies[0]?.userId, undefined);
});
