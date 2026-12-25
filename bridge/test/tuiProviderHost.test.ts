import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import test from "node:test";

import {
  NO_RESUME_IDLE_TIMEOUT_MS,
  PREPARED_COMPACTION_IDLE_PIN_MS,
  TIERED_HARNESS_IDLE_MS,
  computeHarnessIdleTimeoutMs,
  defaultInstanceEnvForDriver,
  discoverCursorApiKeyFromEnvFiles,
  ensurePrivateDir,
  formatRpcError,
  hasLocalDriverCandidate,
  isConfiguredDriverSnapshot,
  isExecutableOnPath,
  normalizeIdleCompactionMode,
  parseCursorEnvFileApiKey,
  providerCredentialSecretFilename,
  resolveTuiPaths,
} from "../src/tuiProviderHost.ts";

test("Cursor env file API key discovery and nested RPC error unwrapping", () => {
  assert.equal(parseCursorEnvFileApiKey("CURSOR_API_KEY=key_abc123\n"), "key_abc123");
  assert.equal(parseCursorEnvFileApiKey('export CURSOR_API_KEY="key_quoted"\n'), "key_quoted");
  assert.equal(parseCursorEnvFileApiKey("# comment\nOTHER=1\n"), null);

  const tmpHome = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-cursor-env-"));
  try {
    const cfgDir = NodePath.join(tmpHome, ".config", "cursor");
    NodeFS.mkdirSync(cfgDir, { recursive: true });
    const envPath = NodePath.join(cfgDir, "native-agent.env");
    NodeFS.writeFileSync(envPath, "CURSOR_API_KEY=key_discovered_123\n");
    const found = discoverCursorApiKeyFromEnvFiles({ env: {}, homeDir: tmpHome });
    assert.deepEqual(found, { apiKey: "key_discovered_123", sourcePath: envPath });
  } finally {
    NodeFS.rmSync(tmpHome, { recursive: true, force: true });
  }

  assert.match(providerCredentialSecretFilename("cursor", "cursor"), /^provider-auth-[0-9a-f]{64}\.bin$/);

  const nested = {
    message: "Failed to ensure cursor provider thread.",
    cause: {
      message: "Cursor Agent SDK open failed.",
      cause: {
        _tag: "ProviderSetupError",
        detail: "Sign in with Grok Build or add CURSOR_API_KEY in provider settings.",
      },
    },
  };
  assert.equal(
    formatRpcError(nested),
    "Failed to ensure cursor provider thread. (cause: Sign in with Grok Build or add CURSOR_API_KEY in provider settings.)",
  );
});

test("defaultInstanceEnvForDriver enables Claude todo tools unless explicitly overridden", () => {
  assert.deepEqual(defaultInstanceEnvForDriver("claudeAgent", {}), [
    { name: "CLAUDE_CODE_ENABLE_TODO_TOOLS", value: "1", sensitive: false },
  ]);
  assert.deepEqual(
    defaultInstanceEnvForDriver("claudeAgent", { CLAUDE_CODE_ENABLE_TODO_TOOLS: "0" }),
    [],
  );
  assert.deepEqual(defaultInstanceEnvForDriver("codex", {}), []);
});

test("computeHarnessIdleTimeoutMs enforces tiered timeouts and pins prepared/idle compaction", () => {
  assert.equal(computeHarnessIdleTimeoutMs({ driverKind: "pi" }), TIERED_HARNESS_IDLE_MS.pi);
  assert.equal(computeHarnessIdleTimeoutMs({ driverKind: "antigravity" }), TIERED_HARNESS_IDLE_MS.antigravity);
  assert.equal(computeHarnessIdleTimeoutMs({ driverKind: "codex" }), TIERED_HARNESS_IDLE_MS.codex);
  assert.equal(computeHarnessIdleTimeoutMs({ driverKind: "claudeAgent", canResume: false }), NO_RESUME_IDLE_TIMEOUT_MS);
  assert.equal(
    computeHarnessIdleTimeoutMs({ driverKind: "claudeAgent", hasPreparedCompaction: true }),
    PREPARED_COMPACTION_IDLE_PIN_MS,
  );
  const now = 1_700_000_000_000;
  const pinned = computeHarnessIdleTimeoutMs({
    driverKind: "claudeAgent",
    idleCompactFireAtMs: now + 50 * 60_000,
    nowMs: now,
  });
  assert.equal(pinned, 51 * 60_000);
  assert.equal(normalizeIdleCompactionMode("before_cache_expires"), "before_cache_expires");
  assert.equal(normalizeIdleCompactionMode("off"), "off");
  assert.equal(normalizeIdleCompactionMode("unknown"), "on_return");
});

test("isConfiguredDriverSnapshot requires installed + ready or authenticated and rejects unauthenticated", () => {
  assert.equal(
    isConfiguredDriverSnapshot({ installed: true, status: "ready", auth: { status: "authenticated" } }),
    true,
  );
  assert.equal(
    isConfiguredDriverSnapshot({ installed: true, status: "ready", auth: { status: "unknown" } }),
    true,
  );
  assert.equal(
    isConfiguredDriverSnapshot({ installed: true, status: "warning", auth: { status: "authenticated" } }),
    true,
  );
  assert.equal(
    isConfiguredDriverSnapshot({ installed: true, status: "warning", auth: { status: "unauthenticated" } }),
    false,
  );
  assert.equal(
    isConfiguredDriverSnapshot({ installed: true, status: "error", auth: { status: "unauthenticated" } }),
    false,
  );
  assert.equal(
    isConfiguredDriverSnapshot({ installed: true, status: "error", auth: { status: "unknown" } }),
    false,
  );
  assert.equal(
    isConfiguredDriverSnapshot({ installed: false, status: "ready", auth: { status: "authenticated" } }),
    false,
  );
});

test("hasLocalDriverCandidate detects PATH binaries, cursor credentials, and skips uninstalled CLIs", () => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_drv_cand_"));
  try {
    const binDir = NodePath.join(tmp, "bin");
    const homeDir = NodePath.join(tmp, "home");
    const runtimeDir = NodePath.join(tmp, "runtime");
    NodeFS.mkdirSync(binDir, { recursive: true });
    NodeFS.mkdirSync(homeDir, { recursive: true });
    NodeFS.mkdirSync(runtimeDir, { recursive: true });

    const agyBin = NodePath.join(binDir, "agy");
    NodeFS.writeFileSync(agyBin, "#!/bin/sh\nexit 0\n");
    NodeFS.chmodSync(agyBin, 0o755);

    const env: NodeJS.ProcessEnv = { PATH: binDir };

    assert.equal(isExecutableOnPath("agy", { env }), true);
    assert.equal(isExecutableOnPath("codex", { env }), false);

    assert.equal(hasLocalDriverCandidate("antigravity", { env, homeDir, runtimeDir }), true);
    assert.equal(hasLocalDriverCandidate("codex", { env, homeDir, runtimeDir }), false);
    assert.equal(hasLocalDriverCandidate("opencode", { env, homeDir, runtimeDir }), false);
    assert.equal(hasLocalDriverCandidate("acpRegistry", { env, homeDir, runtimeDir }), false);
    assert.equal(hasLocalDriverCandidate("acpRegistry", { env, homeDir, runtimeDir, loaded: true }), true);

    // Cursor is NOT a candidate without API key, stored secret, or env file.
    assert.equal(hasLocalDriverCandidate("cursor", { env, homeDir, runtimeDir }), false);
    // Cursor IS a candidate with CURSOR_API_KEY env var.
    assert.equal(
      hasLocalDriverCandidate("cursor", {
        env: { ...env, CURSOR_API_KEY: "test-key" },
        homeDir,
        runtimeDir,
      }),
      true,
    );
    // Cursor IS a candidate with stored credential secret file.
    const secretsDir = NodePath.join(runtimeDir, "userdata", "secrets");
    NodeFS.mkdirSync(secretsDir, { recursive: true });
    NodeFS.writeFileSync(
      NodePath.join(secretsDir, providerCredentialSecretFilename("cursor", "cursor")),
      "opaque-secret",
    );
    assert.equal(hasLocalDriverCandidate("cursor", { env, homeDir, runtimeDir }), true);

    // macOS Application Support native-agent.env discovery
    const macHome = NodePath.join(tmp, "mac-home");
    const macEnvDir = NodePath.join(macHome, "Library", "Application Support", "cursor");
    NodeFS.mkdirSync(macEnvDir, { recursive: true });
    NodeFS.writeFileSync(NodePath.join(macEnvDir, "native-agent.env"), "CURSOR_API_KEY=key_mac_123\n");
    const macFound = discoverCursorApiKeyFromEnvFiles({ env: {}, homeDir: macHome, platform: "darwin" });
    assert.equal(macFound?.apiKey, "key_mac_123");

    // T3CODE_HOME secrets directory detection
    const t3Home = NodePath.join(tmp, "custom-t3");
    const t3Secrets = NodePath.join(t3Home, "userdata", "secrets");
    NodeFS.mkdirSync(t3Secrets, { recursive: true });
    NodeFS.writeFileSync(
      NodePath.join(t3Secrets, providerCredentialSecretFilename("cursor", "cursor")),
      "opaque-secret",
    );
    assert.equal(
      hasLocalDriverCandidate("cursor", {
        env: { ...env, T3CODE_HOME: t3Home },
        homeDir: NodePath.join(tmp, "empty-home"),
        runtimeDir: NodePath.join(tmp, "empty-runtime"),
      }),
      true,
    );
  } finally {
    NodeFS.rmSync(tmp, { recursive: true, force: true });
  }
});

test("resolveTuiPaths uses macOS Library directories on darwin and XDG directories on linux", () => {
  const mac = resolveTuiPaths({ env: {}, homeDir: "/Users/alice", platform: "darwin" });
  assert.equal(mac.dataDir, "/Users/alice/Library/Application Support/eixo");
  assert.equal(mac.configDir, "/Users/alice/Library/Application Support/eixo");
  assert.equal(mac.cacheDir, "/Users/alice/Library/Caches/eixo");

  const linux = resolveTuiPaths({ env: {}, homeDir: "/home/alice", platform: "linux" });
  assert.equal(linux.dataDir, "/home/alice/.local/share/eixo");
  assert.equal(linux.configDir, "/home/alice/.config/eixo");
  assert.equal(linux.cacheDir, "/home/alice/.cache/eixo");
});

test("ensurePrivateDir enforces 0o700 real directory owned by current user", (t) => {
  const tmp = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo_priv_dir_"));
  t.after(() => NodeFS.rmSync(tmp, { recursive: true, force: true }));
  const target = NodePath.join(tmp, "priv");
  ensurePrivateDir(target);
  assert.equal(NodeFS.statSync(target).mode & 0o777, 0o700);
  const link = NodePath.join(tmp, "link");
  NodeFS.symlinkSync(target, link);
  assert.throws(() => ensurePrivateDir(link), /belongs to someone else/);
  if (process.getuid?.() !== 0) {
    assert.throws(() => ensurePrivateDir("/usr"), /belongs to someone else/);
  }
});
