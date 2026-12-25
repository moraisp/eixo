// Sign-ins and settings that other apps of the user left on this machine.
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { ProviderInstanceId, type ServerProviderModel } from "@t3tools/contracts";
import { parseOrchestratorRoleLabel, type OrchestratorConfig } from "./modelResolver.ts";
import { providerCredentialSecretFilename } from "./tuiProviderHost.ts";

/** Takes over the sign-in of the Antigravity CLI, unless ours is newer. */
export function seedAntigravityCredentials(destDir: string): void {
  const tokenNames = [
    "antigravity-oauth-token",
    "antigravity-oauth-token-unified",
    "antigravity-oauth-token-unified-session",
  ];
  const sourceDir = NodePath.join(NodeOS.homedir(), ".gemini", "antigravity-cli");
  let ensuredDir = false;
  try {
    const markerName = "antigravity-oauth-token-unified-session";
    const srcMarker = NodePath.join(sourceDir, markerName);
    const dstMarker = NodePath.join(destDir, markerName);
    for (const name of tokenNames) {
      const src = NodePath.join(sourceDir, name);
      if (!NodeFS.existsSync(src)) continue;
      const dst = NodePath.join(destDir, name);
      let shouldCopy = !NodeFS.existsSync(dst);
      if (!shouldCopy) {
        try {
          shouldCopy = NodeFS.statSync(src).mtimeMs > NodeFS.statSync(dst).mtimeMs;
        } catch {}
      }
      if (!shouldCopy) continue;
      if (!ensuredDir) {
        NodeFS.mkdirSync(destDir, { recursive: true, mode: 0o700 });
        try {
          NodeFS.chmodSync(destDir, 0o700);
        } catch {}
        ensuredDir = true;
      }
      const data = NodeFS.readFileSync(src);
      NodeFS.writeFileSync(dst, data, { mode: 0o600 });
      try {
        NodeFS.chmodSync(dst, 0o600);
      } catch {}
    }
    if (!NodeFS.existsSync(srcMarker) && NodeFS.existsSync(dstMarker) && NodeFS.existsSync(NodePath.join(sourceDir, "antigravity-oauth-token"))) {
      NodeFS.unlinkSync(dstMarker);
    }
  } catch {}
}

/** Takes over a sign-in to Cursor from the desktop app of upstream. Tells whether there is one now. */
export function seedCursorCredentialsIfNeeded(runtimeDir: string, instanceId: ProviderInstanceId): boolean {
  const fileName = providerCredentialSecretFilename("cursor", instanceId);
  const dstDir = NodePath.join(runtimeDir, "userdata", "secrets");
  const dstPath = NodePath.join(dstDir, fileName);
  try {
    if (NodeFS.existsSync(dstPath) && NodeFS.statSync(dstPath).size > 0) {
      return true;
    }
  } catch {}
  // Seed from the upstream desktop app's credential store ($T3CODE_HOME or ~/.t3/userdata/secrets/) if present.
  const roots: Array<string> = [];
  const home = process.env.T3CODE_HOME?.trim();
  if (home) roots.push(home);
  roots.push(NodePath.join(NodeOS.homedir(), ".t3"));
  for (const root of roots) {
    const source = NodePath.join(root, "userdata", "secrets", fileName);
    try {
      if (NodeFS.existsSync(source) && NodeFS.statSync(source).size > 0) {
        NodeFS.mkdirSync(dstDir, { recursive: true, mode: 0o700 });
        try {
          NodeFS.chmodSync(dstDir, 0o700);
        } catch {}
        const data = NodeFS.readFileSync(source);
        NodeFS.writeFileSync(dstPath, data, { mode: 0o600 });
        try {
          NodeFS.chmodSync(dstPath, 0o600);
        } catch {}
        return true;
      }
    } catch {}
  }
  return false;
}

export function readOrchestratorFromSettingsFile(
  filePath: string,
  models: ReadonlyArray<ServerProviderModel> = [],
): { config: OrchestratorConfig; labels: { planner?: string; executor?: string } } | null {
  try {
    if (!NodeFS.existsSync(filePath)) return null;
    const raw = JSON.parse(NodeFS.readFileSync(filePath, "utf8")) as Record<string, unknown>;
    const orch = raw?.orchestrator;
    if (!orch || typeof orch !== "object" || Array.isArray(orch)) return null;
    const rec = orch as Record<string, unknown>;
    const plannerRaw = typeof rec.planner === "string" ? rec.planner.trim() : "";
    const executorRaw = typeof rec.executor === "string" ? rec.executor.trim() : "";
    if (!plannerRaw && !executorRaw) return null;
    const parsedPlanner = parseOrchestratorRoleLabel(plannerRaw, models);
    const parsedExecutor = parseOrchestratorRoleLabel(executorRaw, models);
    return {
      config: {
        plannerModel: parsedPlanner.model,
        plannerEffort: parsedPlanner.effort,
        executorModel: parsedExecutor.model,
        executorEffort: parsedExecutor.effort,
      },
      labels: {
        ...(plannerRaw ? { planner: plannerRaw } : {}),
        ...(executorRaw ? { executor: executorRaw } : {}),
      },
    };
  } catch {
    return null;
  }
}
