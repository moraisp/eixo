import * as assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { describe, it } from "node:test";

import {
  DEFAULT_AUTO_RESUME_MAX_RETRIES,
  MAX_AUTO_RESUME_MAX_RETRIES,
  MAX_RETRY_DELAY_MS,
  USAGE_LIMIT_RESET_BUFFER_MS,
  clampAutoResumeMaxRetries,
  computeRetryBackoffMs,
  decideAutoRecovery,
  executeTurnResumeWithFallback,
  isAntigravityNetworkIssueBanner,
  isResumeUnsupportedError,
  isTransientNetworkMessage,
  pendingRecoveryCancellationReason,
  resolveTurnRecoveryConfig,
  type TurnRecoveryConfig,
} from "../src/turnRecovery.ts";

const DEFAULT_CFG: TurnRecoveryConfig = {
  autoResumeOnError: true,
  autoResumeMaxRetries: 3,
  autoResumeOnUsageLimit: true,
  retryBaseDelayMs: 2_000,
};

describe("turnRecovery", () => {
  it("resolves defaults, settings.json values, clamping, and overrides", () => {
    const tmpDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-recovery-cfg-"));
    try {
      const def = resolveTurnRecoveryConfig(tmpDir);
      assert.equal(def.autoResumeOnError, true);
      assert.equal(DEFAULT_AUTO_RESUME_MAX_RETRIES, 3);
      assert.equal(def.autoResumeMaxRetries, 3);
      assert.equal(def.autoResumeOnUsageLimit, true);
      assert.equal(clampAutoResumeMaxRetries(0), 0);
      assert.equal(clampAutoResumeMaxRetries(30), 30);
      assert.equal(clampAutoResumeMaxRetries(120), 120);

      NodeFS.writeFileSync(
        NodePath.join(tmpDir, "settings.json"),
        JSON.stringify({
          auto_resume_on_error: false,
          auto_resume_max_retries: 999,
          auto_resume_on_usage_limit: false,
        }),
      );
      const loaded = resolveTurnRecoveryConfig(tmpDir);
      assert.equal(loaded.autoResumeOnError, false);
      assert.equal(loaded.autoResumeMaxRetries, MAX_AUTO_RESUME_MAX_RETRIES);
      assert.equal(loaded.autoResumeOnUsageLimit, false);

      const overridden = resolveTurnRecoveryConfig(tmpDir, {
        autoResumeOnError: true,
        autoResumeMaxRetries: -5,
        autoResumeOnUsageLimit: true,
        retryBaseDelayMs: 500,
      });
      assert.equal(overridden.autoResumeOnError, true);
      assert.equal(overridden.autoResumeMaxRetries, 0);
      assert.equal(overridden.autoResumeOnUsageLimit, true);
      assert.equal(overridden.retryBaseDelayMs, 500);
      assert.equal(clampAutoResumeMaxRetries("bad"), DEFAULT_AUTO_RESUME_MAX_RETRIES);
    } finally {
      NodeFS.rmSync(tmpDir, { recursive: true, force: true });
    }
  });

  it("detects ProviderResumeUnsupportedError directly and through wrapped causes", () => {
    assert.equal(isResumeUnsupportedError({ _tag: "ProviderResumeUnsupportedError" }), true);
    assert.equal(
      isResumeUnsupportedError({
        _tag: "ProviderAdapterTurnStartError",
        cause: { _tag: "ProviderResumeUnsupportedError" },
      }),
      true,
    );
    assert.equal(
      isResumeUnsupportedError(
        new Error("This provider cannot resume without a new message. Send a message to continue."),
      ),
      true,
    );
    assert.equal(isResumeUnsupportedError(new Error("ECONNRESET socket hang up")), false);
    assert.equal(isResumeUnsupportedError(null), false);
  });

  it("schedules usage_limit auto-resume with resetAt buffer and guards against loops", () => {
    const now = Date.parse("2026-12-23T18:00:00.000Z");
    const resetAt = "2026-12-23T18:05:00.000Z";

    const d1 = decideAutoRecovery({
      failure: {
        class: "usage_limit",
        message: "Quota reached",
        code: "rate_limit",
        retryable: false,
        resetAt,
      },
      nowMs: now,
      attempt: 0,
      config: DEFAULT_CFG,
    });
    assert.equal(d1.action, "retry");
    assert.equal(d1.kind, "usage_limit");
    assert.equal(d1.delayMs, 5 * 60_000 + USAGE_LIMIT_RESET_BUFFER_MS);
    assert.equal(d1.resetAt, resetAt);
    assert.equal(d1.reopenRuntime, false);

    // Same reset window already retried -> do not loop.
    const dup = decideAutoRecovery({
      failure: { class: "usage_limit", message: "Quota reached", resetAt },
      nowMs: now,
      attempt: 0,
      lastUsageLimitResetAt: resetAt,
      config: DEFAULT_CFG,
    });
    assert.equal(dup.action, "none");
    assert.equal(dup.reason, "usage_limit_already_retried_window");

    // Past resetAt -> do not loop.
    const past = decideAutoRecovery({
      failure: { class: "usage_limit", message: "Quota reached", resetAt: "2026-12-23T17:59:00.000Z" },
      nowMs: now,
      attempt: 0,
      config: DEFAULT_CFG,
    });
    assert.equal(past.action, "none");
    assert.equal(past.reason, "usage_limit_reset_in_past");

    // Disabled via setting -> none.
    const disabled = decideAutoRecovery({
      failure: { class: "usage_limit", message: "Quota reached", resetAt },
      nowMs: now,
      attempt: 0,
      config: { ...DEFAULT_CFG, autoResumeOnUsageLimit: false },
    });
    assert.equal(disabled.action, "none");
  });

  it("schedules exponential backoff for transient network errors and stops at max retries", () => {
    const now = 1_700_000_000_000;
    const netFailure = {
      class: "transport_error",
      message: "fetch failed: ECONNRESET",
      code: null,
      retryable: null,
    };

    const a0 = decideAutoRecovery({ failure: netFailure, nowMs: now, attempt: 0, config: DEFAULT_CFG });
    assert.equal(a0.action, "retry");
    assert.equal(a0.kind, "transient_network");
    assert.equal(a0.delayMs, 2_000);
    assert.equal(a0.attempt, 1);
    assert.equal(a0.reopenRuntime, true);

    const a1 = decideAutoRecovery({ failure: netFailure, nowMs: now, attempt: 1, config: DEFAULT_CFG });
    assert.equal(a1.action, "retry");
    assert.equal(a1.delayMs, 4_000);
    assert.equal(a1.attempt, 2);

    const a2 = decideAutoRecovery({ failure: netFailure, nowMs: now, attempt: 2, config: DEFAULT_CFG });
    assert.equal(a2.action, "retry");
    assert.equal(a2.delayMs, 8_000);
    assert.equal(a2.attempt, 3);

    const a3 = decideAutoRecovery({ failure: netFailure, nowMs: now, attempt: 3, config: DEFAULT_CFG });
    assert.equal(a3.action, "none");
    assert.equal(a3.reason, "max_retries_exhausted");

    assert.equal(computeRetryBackoffMs(10, 2_000), MAX_RETRY_DELAY_MS);
    assert.equal(MAX_RETRY_DELAY_MS, 60_000);
    assert.equal(computeRetryBackoffMs(4, 2_000), 32_000);
    assert.equal(computeRetryBackoffMs(5, 2_000), 60_000);
  });

  it("recognizes Antigravity network issue banners and DNS/unreachable network errors", () => {
    assert.equal(
      isAntigravityNetworkIssueBanner("\n⚠ There was a network issue connecting to the server, please try again.\n"),
      true,
    );
    assert.equal(
      isAntigravityNetworkIssueBanner("There was a network issue connecting to the server, please try again."),
      true,
    );
    assert.equal(
      isAntigravityNetworkIssueBanner(
        "The log said: ⚠ There was a network issue connecting to the server, please try again.",
      ),
      false,
    );
    assert.equal(isTransientNetworkMessage("There was a network issue connecting to Antigravity."), true);
    assert.equal(
      isTransientNetworkMessage('dial tcp: lookup daily-cloudcode-pa.googleapis.com: no such host'),
      true,
    );
    assert.equal(isTransientNetworkMessage("connect: network is unreachable"), true);
  });

  it("does not auto-retry permanent, permission, validation, or retryable=false errors", () => {
    const now = 1_700_000_000_000;
    for (const failure of [
      { class: "permission_error", message: "Denied", retryable: true },
      { class: "validation_error", message: "fetch failed", retryable: false },
      { class: "provider_error", message: "401 Unauthorized: invalid API key", retryable: null },
      { class: "transport_error", message: "ECONNRESET", retryable: false },
      { class: "provider_error", message: "Prompt is too long for model", retryable: null },
    ]) {
      const dec = decideAutoRecovery({ failure, nowMs: now, attempt: 0, config: DEFAULT_CFG });
      assert.equal(dec.action, "none", `Expected none for ${JSON.stringify(failure)}`);
    }
  });

  it("executeTurnResumeWithFallback uses native resume when supported and falls back cleanly", async () => {
    let nativeCalls = 0;
    let fallbackCalls = 0;

    // 1) Native supported -> calls native only
    const r1 = await executeTurnResumeWithFallback({
      hasNativeResume: true,
      runNativeResume: async () => {
        nativeCalls += 1;
      },
      runFallbackStart: async () => {
        fallbackCalls += 1;
      },
    });
    assert.equal(r1.mode, "native");
    assert.equal(nativeCalls, 1);
    assert.equal(fallbackCalls, 0);

    // 2) Native unavailable (e.g. Antigravity) -> calls fallback directly
    const r2 = await executeTurnResumeWithFallback({
      hasNativeResume: false,
      runNativeResume: async () => {
        nativeCalls += 1;
      },
      runFallbackStart: async () => {
        fallbackCalls += 1;
      },
    });
    assert.equal(r2.mode, "fallback");
    assert.equal(nativeCalls, 1);
    assert.equal(fallbackCalls, 1);

    // 3) Native throws ProviderResumeUnsupportedError (e.g. Cursor without checkpoint) -> falls back
    const r3 = await executeTurnResumeWithFallback({
      hasNativeResume: true,
      runNativeResume: async () => {
        nativeCalls += 1;
        throw {
          _tag: "ProviderAdapterTurnStartError",
          cause: { _tag: "ProviderResumeUnsupportedError" },
        };
      },
      runFallbackStart: async () => {
        fallbackCalls += 1;
      },
    });
    assert.equal(r3.mode, "fallback");
    assert.equal(nativeCalls, 2);
    assert.equal(fallbackCalls, 2);

    // 4) Pending handoff context (mustPrompt=true) -> falls back to carry prompt
    const r4 = await executeTurnResumeWithFallback({
      hasNativeResume: true,
      mustPrompt: true,
      runNativeResume: async () => {
        nativeCalls += 1;
      },
      runFallbackStart: async () => {
        fallbackCalls += 1;
      },
    });
    assert.equal(r4.mode, "fallback");
    assert.equal(nativeCalls, 2);
    assert.equal(fallbackCalls, 3);

    // 5) Real runtime error from resumeTurn -> rethrows instead of masking
    await assert.rejects(
      executeTurnResumeWithFallback({
        hasNativeResume: true,
        runNativeResume: async () => {
          throw new Error("ECONNRESET during resume");
        },
        runFallbackStart: async () => {
          fallbackCalls += 1;
        },
      }),
      /ECONNRESET during resume/,
    );
    assert.equal(fallbackCalls, 3);
  });

  it("pendingRecoveryCancellationReason enforces budgets and keeps usage_limit policy separate", () => {
    const netPending = { kind: "transient_network" as const, attempt: 2, resetAt: null };
    assert.equal(pendingRecoveryCancellationReason(netPending, DEFAULT_CFG), null);
    assert.equal(
      pendingRecoveryCancellationReason(netPending, { ...DEFAULT_CFG, autoResumeMaxRetries: 2 }),
      null,
    );
    assert.equal(
      pendingRecoveryCancellationReason(netPending, { ...DEFAULT_CFG, autoResumeMaxRetries: 1 }),
      "budget_exceeded",
    );
    assert.equal(
      pendingRecoveryCancellationReason(netPending, { ...DEFAULT_CFG, autoResumeMaxRetries: 0 }),
      "disabled",
    );
    assert.equal(
      pendingRecoveryCancellationReason(netPending, { ...DEFAULT_CFG, autoResumeOnError: false }),
      "disabled",
    );
    assert.equal(
      pendingRecoveryCancellationReason(netPending, { ...DEFAULT_CFG, autoResumeOnUsageLimit: false }),
      null,
    );

    const quotaResetPending = {
      kind: "usage_limit" as const,
      attempt: 1,
      resetAt: "2026-12-29T12:00:00.000Z",
    };
    assert.equal(
      pendingRecoveryCancellationReason(quotaResetPending, {
        ...DEFAULT_CFG,
        autoResumeOnError: false,
        autoResumeMaxRetries: 0,
      }),
      null,
    );
    assert.equal(
      pendingRecoveryCancellationReason(quotaResetPending, {
        ...DEFAULT_CFG,
        autoResumeOnUsageLimit: false,
      }),
      "disabled",
    );

    const rateLimitBackoffPending = { kind: "usage_limit" as const, attempt: 2, resetAt: null };
    assert.equal(
      pendingRecoveryCancellationReason(rateLimitBackoffPending, {
        ...DEFAULT_CFG,
        autoResumeOnError: false,
      }),
      null,
    );
    assert.equal(
      pendingRecoveryCancellationReason(rateLimitBackoffPending, {
        ...DEFAULT_CFG,
        autoResumeMaxRetries: 1,
      }),
      "budget_exceeded",
    );
    assert.equal(
      pendingRecoveryCancellationReason(rateLimitBackoffPending, {
        ...DEFAULT_CFG,
        autoResumeMaxRetries: 0,
      }),
      "disabled",
    );
  });
});
