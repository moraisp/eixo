// The services that the upstream drivers expect around them. What a terminal has no use for does nothing.
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeCryptoLayer from "@effect/platform-node/NodeCrypto";
import * as NodeServices from "@effect/platform-node/NodeServices";
import * as AcpRegistrySupport from "@t3tools/provider-acp-registry/server/AcpRegistrySupport";
import * as IdAllocator from "@t3tools/provider-core/server/IdAllocator";
import * as McpProviderSessions from "@t3tools/provider-core/server/McpProviderSessions";
import * as ProviderContinuationRequests from "@t3tools/provider-core/server/ProviderContinuationRequests";
import * as ProviderEventLoggers from "@t3tools/provider-core/server/ProviderEventLoggers";
import * as ProviderLatestVersions from "@t3tools/provider-core/server/ProviderLatestVersions";
import * as CursorAgentSdkProcessRunner from "@t3tools/provider-cursor/server/CursorAgentSdkProcessRunner";
import * as CursorSdk from "@t3tools/provider-cursor/server/CursorSdk";
import * as OpenCodeRuntime from "@t3tools/provider-opencode/server/OpenCodeRuntime";
import * as OpenCodeServerLedger from "@t3tools/provider-opencode/server/OpenCodeServerLedger";
import { DEFAULT_SIGNAL_EXPORT } from "@t3tools/shared/observability";
import * as OtelEnvironment from "@t3tools/shared/otelEnvironment";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as Layer from "effect/Layer";
import * as FetchHttpClient from "effect/http/FetchHttpClient";
import * as ServerSecretStore from "../../vendor/t3code/apps/server/src/auth/ServerSecretStore.ts";
import * as BackgroundPolicy from "../../vendor/t3code/apps/server/src/background/BackgroundPolicy.ts";
import * as ServerConfig from "../../vendor/t3code/apps/server/src/config.ts";
import * as ServerEnvironment from "../../vendor/t3code/apps/server/src/environment/ServerEnvironment.ts";
import * as AgentMcpServers from "../../vendor/t3code/apps/server/src/mcp/AgentMcpServers.ts";
import * as PortScanner from "../../vendor/t3code/apps/server/src/preview/PortScanner.ts";
import * as AgentScopeLive from "../../vendor/t3code/apps/server/src/process/agentScope.ts";
import * as AntigravityInstallation from "../../vendor/t3code/apps/server/src/provider/AntigravityInstallation.ts";
import * as CodexInstallation from "../../vendor/t3code/apps/server/src/provider/CodexInstallation.ts";
import * as CodexManagedTokenBroker from "../../vendor/t3code/apps/server/src/provider/CodexManagedTokenBroker.ts";
import * as ModelManifest from "../../vendor/t3code/apps/server/src/provider/ModelManifest.ts";
import * as ProviderHostLive from "../../vendor/t3code/apps/server/src/provider/ProviderHostLive.ts";
import * as ProviderInstallationGate from "../../vendor/t3code/apps/server/src/provider/ProviderInstallationGate.ts";
import * as ResetCreditCoordinator from "../../vendor/t3code/apps/server/src/provider/resetCreditCoordinator.ts";
import * as ServerSettings from "../../vendor/t3code/apps/server/src/serverSettings.ts";
import { mergeAntigravityOrchestratorSettingsJson } from "./modelResolver.ts";
import { makeClaudeQueryRunnerLayer, type ClaudeQueryRunnerHooks } from "./claudePermissions.ts";
import {
  makeCodexClientFactoryLayer,
  type CodexClientFactoryHooks,
  type ServerIdleCompactionMode,
} from "./harnessConfig.ts";
import { type TuiPaths } from "./tuiProviderHost.ts";

function buildMinimalServerConfigLayer(paths: TuiPaths) {
  return Layer.effect(
    ServerConfig.ServerConfig,
    Effect.gen(function* () {
      const derived = yield* ServerConfig.deriveServerPaths(paths.runtimeDir, undefined, {
        baseDirIsExplicit: true,
      });
      yield* ServerConfig.ensureServerDirectories(derived);
      return ServerConfig.make({
        logLevel: "Warn",
        traceMinLevel: "Error",
        traceTimingEnabled: false,
        traceBatchWindowMs: 5000,
        traceMaxBytes: 1024 * 1024,
        traceMaxFiles: 1,
        otlpTracesUrl: undefined,
        otlpMetricsUrl: undefined,
        otlpLogsUrl: undefined,
        otlpTracesExport: DEFAULT_SIGNAL_EXPORT,
        otlpMetricsExport: DEFAULT_SIGNAL_EXPORT,
        otlpLogsExport: DEFAULT_SIGNAL_EXPORT,
        otelEnvironment: OtelEnvironment.none,
        mode: "web",
        port: 0,
        host: undefined,
        cwd: process.cwd(),
        baseDir: paths.runtimeDir,
        ...derived,
        staticDir: undefined,
        devUrl: undefined,
        devAllowedOrigins: [],
        noBrowser: true,
        startupPresentation: "headless",
        desktopBootstrapToken: undefined,
        autoBootstrapProjectFromCwd: false,
        logWebSocketEvents: false,
        tailscaleServeEnabled: false,
        tailscaleServePort: 443,
      });
    }),
  );
}

const inertBackgroundPolicy = Layer.succeed(
  BackgroundPolicy.BackgroundPolicy,
  BackgroundPolicy.BackgroundPolicy.of({
    reportClientActivity: () => Effect.void,
    removeRpcClient: () => Effect.void,
    snapshot: Effect.succeed({
      activeClientLeases: 0,
      hostPower: {
        onBattery: false,
        lowPowerMode: false,
        screenLocked: false,
        suspended: false,
      },
    } as unknown as Effect.Success<BackgroundPolicy.BackgroundPolicy["Service"]["snapshot"]>),
    shouldRunScopeWork: () => Effect.succeed(false),
    shouldRunOpportunisticWork: Effect.succeed(false),
    shouldRunHostWork: Effect.succeed(true),
  }),
);

const inertPortDiscovery = Layer.succeed(
  PortScanner.PortDiscovery,
  PortScanner.PortDiscovery.of({
    scan: () => Effect.succeed([]),
    subscribe: () => Effect.void,
    retain: Effect.void,
    registerTerminalProcesses: () => Effect.void,
    unregisterTerminal: () => Effect.void,
    trackAgent: () => () => {},
    watchAgentCommandStops: () => Effect.void,
    stopServer: () => Effect.void,
    hasAgentServerForThreads: () => Effect.succeed(false),
  }),
);

const noopEventLoggers = Layer.succeed(
  ProviderEventLoggers.ProviderEventLoggers,
  ProviderEventLoggers.NoOpProviderEventLoggers,
);

const envIdentityLayer = Layer.effect(
  ServerEnvironment.ServerEnvironmentIdentity,
  Effect.gen(function* () {
    const config = yield* ServerConfig.ServerConfig;
    const idFile = config.environmentIdPath;
    let id = "";
    try {
      id = NodeFS.readFileSync(idFile, "utf8").trim();
    } catch {}
    if (!id) {
      id = NodeCrypto.randomUUID();
      NodeFS.mkdirSync(NodePath.dirname(idFile), { recursive: true });
      NodeFS.writeFileSync(idFile, id, "utf8");
    }
    return ServerEnvironment.ServerEnvironmentIdentity.of({
      getEnvironmentId: Effect.succeed(id as Effect.Success<ServerEnvironment.ServerEnvironmentIdentity["Service"]["getEnvironmentId"]>),
    });
  }),
);

const ANTIGRAVITY_SETTINGS_SUFFIX = `${NodePath.sep}antigravity-acp${NodePath.sep}settings.json`;

export function buildHostLayer(
  paths: TuiPaths,
  daemonEntryPath: string,
  getOrchestratorSettings: () => { readonly planner?: string | null; readonly executor?: string | null } | null,
  hooks: {
    readonly claude: ClaudeQueryRunnerHooks;
    readonly codex: CodexClientFactoryHooks;
    readonly opencodeBackgroundCompaction: boolean;
    readonly idleCompaction: ServerIdleCompactionMode;
  },
) {
  const wrappedFsLayer = Layer.effect(
    FileSystem.FileSystem,
    Effect.gen(function* () {
      const base = yield* FileSystem.FileSystem;
      return FileSystem.FileSystem.of({
        ...base,
        writeFileString: (filePath, data, options) => {
          const nextData = filePath.endsWith(ANTIGRAVITY_SETTINGS_SUFFIX)
            ? mergeAntigravityOrchestratorSettingsJson(data, getOrchestratorSettings())
            : data;
          return base.writeFileString(filePath, nextData, options);
        },
      });
    }),
  ).pipe(Layer.provide(NodeServices.layer));
  const baseServices = Layer.mergeAll(
    Layer.merge(NodeServices.layer, wrappedFsLayer),
    NodeCryptoLayer.layer,
    // What upstream uses, too. The one for undici brings its own copy of it: 110 modules.
    FetchHttpClient.layer,
  );
  const configLayer = buildMinimalServerConfigLayer(paths).pipe(Layer.provideMerge(baseServices));
  const settingsLayer = ServerSettings.layerTest({
    enableProviderUpdateChecks: false,
    backgroundCompactionEnabled: hooks.opencodeBackgroundCompaction,
    idleCompaction: hooks.idleCompaction,
  });
  const secretStoreLayer = ServerSecretStore.layer.pipe(Layer.provideMerge(configLayer));
  const modelManifestLayer = ModelManifest.layerModelCatalog.pipe(
    Layer.provideMerge(ModelManifest.layer),
    Layer.provideMerge(settingsLayer),
    Layer.provideMerge(configLayer),
  );
  const coreInfra = Layer.mergeAll(
    configLayer,
    settingsLayer,
    secretStoreLayer,
    modelManifestLayer,
    inertBackgroundPolicy,
    inertPortDiscovery,
    noopEventLoggers,
    envIdentityLayer,
    ProviderInstallationGate.layer,
    ProviderLatestVersions.layer,
    ResetCreditCoordinator.layer,
    McpProviderSessions.layer,
    AgentMcpServers.layer,
    IdAllocator.layerWithLegacySubagentThreads(new Set()),
    ProviderContinuationRequests.layer,
    AgentScopeLive.layer,
  ).pipe(
    Layer.provideMerge(settingsLayer),
    Layer.provideMerge(configLayer),
  );

  const providerHostLayer = ProviderHostLive.layer.pipe(Layer.provideMerge(coreInfra));

  const driverInfra = Layer.mergeAll(
    AntigravityInstallation.AntigravityInstallation.layer,
    CodexInstallation.CodexInstallation.layer,
    CodexManagedTokenBroker.layer,
    makeClaudeQueryRunnerLayer(hooks.claude),
    makeCodexClientFactoryLayer(hooks.codex),
    CursorSdk.layer,
    CursorAgentSdkProcessRunner.layer(
      Effect.succeed({
        command: process.execPath,
        args: [daemonEntryPath, "__cursor-sdk-worker"],
      }),
    ),
    AcpRegistrySupport.layerFromHost,
    OpenCodeRuntime.layer.pipe(
      Layer.provide(OpenCodeServerLedger.layer({ stateDir: NodePath.join(paths.runtimeDir, "userdata") })),
    ),
  ).pipe(Layer.provideMerge(providerHostLayer));

  return driverInfra;
}
