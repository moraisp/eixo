import * as NodeFS from "node:fs";
import * as NodeModule from "node:module";
import * as NodeNet from "node:net";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

import {
  DEFAULT_DAEMON_IDLE_MS,
  ensurePrivateDir,
  formatRpcError,
  resolveTuiPaths,
} from "./tuiProviderHost.ts";
import { installTuiInstructionHooks } from "./tuiInstructionHooks.ts";

const command = process.argv[2];

/**
 * What an agent's shell says about its own session. The daemon serves many sessions and outlives that agent, so a
 * harness must not take these for its own: with an inherited task list id, all Claude sessions share one list.
 */
const OUTER_SESSION_VARIABLES = [
  "CLAUDECODE",
  "CLAUDE_CODE_CHILD_SESSION",
  "CLAUDE_CODE_SESSION_ID",
  "CLAUDE_CODE_HOST_SESSION_ID",
  "CLAUDE_CODE_TASK_LIST_ID",
  "CLAUDE_CODE_MESSAGING_SOCKET",
  "CLAUDE_CODE_MESSAGING_TOKEN",
  "CLAUDE_CODE_CHILD_NOTES_DIR",
  "CLAUDE_CODE_SESSION_ATTENDED",
  "CLAUDE_CODE_ENTRYPOINT",
  "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
  "CLAUDE_PID",
  "CLAUDE_EFFORT",
  "CLAUDE_AGENT_SDK_VERSION",
  "CLAUDE_PLUGIN_DATA",
  "CLAUDE_PLUGIN_ROOT",
  "AI_AGENT",
  "CODEX_THREAD_ID",
  "T3CODE_THREAD_ID",
  "EIXO_SECRET_SESSION",
  "EIXO_SECRET_TICKET",
  "EIXO_SESSION_ID",
  "EIXO_TEAM_LEAD_SESSION",
];

function enableCompileCache(dir: string): void {
  try {
    NodeFS.mkdirSync(dir, { recursive: true });
    if (typeof NodeModule.enableCompileCache === "function") {
      NodeModule.enableCompileCache(dir);
    }
  } catch {}
}

async function runFastPathIfRequested(): Promise<boolean> {
  if (command === "acp-mcp-bridge" || command === "acp-mcp-call") {
    const paths = resolveTuiPaths();
    enableCompileCache(paths.compileCacheDir);
    const { runAcpMcpCliFastPath } = await import(
      "../../vendor/t3code/apps/server/src/mcp/AcpMcpStdioBridge.ts"
    );
    await runAcpMcpCliFastPath(command, process.argv.slice(3));
    return true;
  }
  if (command === "__cursor-sdk-worker") {
    const [{ installCursorHook }, { customizeSkillDir, installCursorSkill }, { secretEnvironment }] = await Promise.all([
      import("./permissionHook.ts"),
      import("./customizeSkill.ts"),
      import("./secrets.ts"),
    ]);
    const paths = resolveTuiPaths();
    installCursorHook(paths.socketPath);
    installCursorSkill(customizeSkillDir(paths, NodeOS.homedir()));
    Object.assign(process.env, secretEnvironment(paths.runtimeDir, process.env.PATH ?? ""));
    const [NodeServices, { runCursorSdkWorker }] = await Promise.all([
      import("@effect/platform-node/NodeServices"),
      import("@t3tools/provider-cursor/server/worker"),
    ]);
    await runCursorSdkWorker(NodeServices.layer);
    return true;
  }
  return false;
}

function isSocketAlive(socketPath: string): Promise<boolean> {
  return new Promise((resolve) => {
    const client = NodeNet.createConnection(socketPath);
    const done = (alive: boolean) => {
      client.removeAllListeners();
      client.destroy();
      resolve(alive);
    };
    client.once("connect", () => done(true));
    client.once("error", () => done(false));
    client.setTimeout(500, () => done(false));
  });
}

/** Ends when the caller hangs up. For the programs that make one call and wait for a person. */
function whileConnected(socket: NodeNet.Socket): AbortSignal {
  const gone = new AbortController();
  if (socket.destroyed) gone.abort();
  else socket.once("close", () => gone.abort());
  return gone.signal;
}

async function main(): Promise<void> {
  // The fast paths run inside a session and need its variables.
  if (await runFastPathIfRequested()) return;
  for (const name of OUTER_SESSION_VARIABLES) delete process.env[name];

  const paths = resolveTuiPaths();
  enableCompileCache(paths.compileCacheDir);
  const socketDir = NodePath.dirname(paths.socketPath);
  const fallbackRuntimeDir = NodePath.join(
    "/tmp",
    `eixo-${typeof process.getuid === "function" ? process.getuid() : "user"}`,
  );
  if (NodePath.resolve(socketDir) === NodePath.resolve(fallbackRuntimeDir) || !process.env.EIXO_SOCKET) {
    ensurePrivateDir(socketDir);
  } else {
    NodeFS.mkdirSync(socketDir, { recursive: true, mode: 0o700 });
  }
  NodeFS.mkdirSync(paths.runtimeDir, { recursive: true, mode: 0o700 });
  NodeFS.mkdirSync(paths.logsDir, { recursive: true, mode: 0o700 });
  try {
    NodeFS.chmodSync(paths.logsDir, 0o700);
  } catch {}

  const existingSocket = NodeFS.lstatSync(paths.socketPath, { throwIfNoEntry: false });
  if (existingSocket) {
    if (!existingSocket.isSymbolicLink() && existingSocket.isSocket() && (await isSocketAlive(paths.socketPath))) {
      console.error(`[eixo daemon] Already listening on ${paths.socketPath}`);
      process.exit(0);
    }
    NodeFS.rmSync(paths.socketPath, { force: true });
  }

  installTuiInstructionHooks();
  const { Bridge } = await import("./bridge.ts");

  interface ClientConn {
    readonly id: string;
    readonly socket: NodeNet.Socket;
    readonly sessionIds: Set<string>;
    /** Sessions this client only watches: it gets their events but does not keep them open. */
    readonly viewerSessionIds: Set<string>;
  }

  const clients = new Map<string, ClientConn>();
  const orphanTimers = new Map<string, ReturnType<typeof setTimeout>>();
  /** The client that answers a session's client tools: the one that offered them last. */
  const toolOwners = new Map<string, string>();
  const ORPHAN_SESSION_GRACE_MS = Number(process.env.EIXO_ORPHAN_GRACE_MS ?? 10_000);
  const hotReloadEnabled = process.env.EIXO_HOT_RELOAD !== "0";
  let nextClientId = 1;
  let idleShutdownTimer: ReturnType<typeof setTimeout> | null = null;
  let shuttingDown = false;
  let ownedSocketIno: number | bigint | null = null;
  let sourceWatcher: NodeFS.FSWatcher | null = null;
  let watchDebounceTimer: ReturnType<typeof setTimeout> | null = null;
  let reloadWaitTimer: ReturnType<typeof setInterval> | null = null;
  let reloadSettleTimer: ReturnType<typeof setTimeout> | null = null;
  let pendingHotReload = false;
  let pendingReloadFiles: Array<string> = [];

  const cancelOrphanTimer = (sid: string) => {
    const t = orphanTimers.get(sid);
    if (t) {
      clearTimeout(t);
      orphanTimers.delete(sid);
    }
  };

  const hasClientForSession = (sid: string): boolean => {
    for (const c of clients.values()) {
      if (c.sessionIds.has(sid)) return true;
    }
    return false;
  };

  /** Closes a session nobody is attached to, after a grace period in which a pane may reconnect. */
  const scheduleOrphanClose = (sid: string) => {
    if (hasClientForSession(sid) || orphanTimers.has(sid)) return;
    const timer = setTimeout(() => {
      orphanTimers.delete(sid);
      if (hasClientForSession(sid)) return;
      void bridge
        .closeSession(sid)
        .catch(() => {})
        .finally(() => {
          if (clients.size === 0) scheduleIdleExit();
        });
    }, Math.max(0, ORPHAN_SESSION_GRACE_MS));
    timer.unref();
    orphanTimers.set(sid, timer);
  };

  /** Subscribes a client to a session, unless the client left while the session was being prepared. */
  const adoptSession = (client: ClientConn, sid: string) => {
    if (!clients.has(client.id)) {
      scheduleOrphanClose(sid);
      return;
    }
    cancelOrphanTimer(sid);
    client.sessionIds.add(sid);
    client.viewerSessionIds.delete(sid);
  };

  const NO_TOOL_OWNER = "The eixo window that provides this tool is gone.";
  const MAX_CLIENT_BUFFER_BYTES = 8 * 1024 * 1024;
  /** A client this far behind is stalled; keeping its backlog would exhaust the heap for every pane. */
  const MAX_STALLED_CLIENT_BYTES = 64 * 1024 * 1024;
  const sendEncoded = (socket: NodeNet.Socket, encoded: string, droppable = false) => {
    if (socket.destroyed || !socket.writable) return;
    if (droppable && socket.writableLength > MAX_CLIENT_BUFFER_BYTES) return;
    if (socket.writableLength > MAX_STALLED_CLIENT_BYTES) {
      console.error("[eixo daemon] dropping stalled client");
      socket.destroy();
      return;
    }
    socket.write(encoded);
  };

  const sendLine = (socket: NodeNet.Socket, obj: unknown) => {
    sendEncoded(socket, `${JSON.stringify(obj)}\n`);
  };

  const broadcastEvent = (
    event: string,
    sessionId: string | null,
    payload: unknown,
    targetClientId?: string,
  ) => {
    if (event === "client_tool.call" && sessionId !== null) {
      const owner = clients.get(toolOwners.get(sessionId) ?? "");
      if (owner) sendLine(owner.socket, { event, sessionId, payload });
      else bridge.rejectClientCalls(sessionId, NO_TOOL_OWNER);
      return;
    }
    const droppable =
      event === "assistant.delta" ||
      event === "reasoning.delta" ||
      event === "command_output.frame" ||
      event === "subagent.activity";
    if (targetClientId !== undefined) {
      const target = clients.get(targetClientId);
      if (target) {
        sendEncoded(target.socket, `${JSON.stringify({ event, sessionId, payload })}\n`, droppable);
      }
      return;
    }
    let encoded: string | null = null;
    for (const client of clients.values()) {
      if (sessionId === null || client.sessionIds.has(sessionId) || client.viewerSessionIds.has(sessionId)) {
        if (encoded === null) {
          encoded = `${JSON.stringify({ event, sessionId, payload })}\n`;
        }
        sendEncoded(client.socket, encoded, droppable);
      }
    }
    if (event === "session.closed" && sessionId !== null) {
      toolOwners.delete(sessionId);
      for (const client of clients.values()) {
        client.sessionIds.delete(sessionId);
        client.viewerSessionIds.delete(sessionId);
      }
    }
    if (pendingHotReload && (event === "turn.completed" || event === "session.error")) {
      scheduleReloadWhenIdle(250);
    }
  };

  const entryPath = NodeURL.fileURLToPath(import.meta.url);
  const bridgeSrcDir = NodePath.dirname(entryPath);
  const bridge = new Bridge(paths, entryPath, broadcastEvent);

  const unlinkOwnedSocket = () => {
    try {
      if (ownedSocketIno !== null) {
        const st = NodeFS.lstatSync(paths.socketPath);
        if (st.ino !== ownedSocketIno) return;
      }
      NodeFS.rmSync(paths.socketPath, { force: true });
    } catch {}
  };

  const isWatchedSourceName = (name: string): boolean => {
    if (!name || name.startsWith(".") || name.endsWith("~") || name.endsWith(".tmp") || name.endsWith(".swp")) {
      return false;
    }
    return name.endsWith(".ts") || name.endsWith(".js") || name.endsWith(".mjs") || name.endsWith(".json");
  };

  const snapshotBridgeSources = (): Map<string, string> => {
    const snap = new Map<string, string>();
    try {
      for (const entry of NodeFS.readdirSync(bridgeSrcDir)) {
        if (!isWatchedSourceName(entry)) continue;
        try {
          const st = NodeFS.statSync(NodePath.join(bridgeSrcDir, entry));
          if (st.isFile()) {
            snap.set(entry, `${st.size}:${Math.trunc(st.mtimeMs)}:${st.ino}`);
          }
        } catch {}
      }
    } catch {}
    return snap;
  };

  let sourceSnapshot = snapshotBridgeSources();

  const triggerHotReload = (reason: string, files: ReadonlyArray<string>, force = false) => {
    if (shuttingDown) return;
    if (!force && bridge.hasActiveWork) return;
    pendingHotReload = false;
    if (reloadWaitTimer) {
      clearInterval(reloadWaitTimer);
      reloadWaitTimer = null;
    }
    if (reloadSettleTimer) {
      clearTimeout(reloadSettleTimer);
      reloadSettleTimer = null;
    }
    broadcastEvent("daemon.restarting", null, { reason, files });
    const t = setTimeout(() => {
      void shutdown(reason);
    }, 60);
    t.unref();
  };

  const scheduleReloadWhenIdle = (settleMs: number) => {
    if (shuttingDown || !pendingHotReload) return;
    if (!bridge.hasActiveWork) {
      if (reloadWaitTimer) {
        clearInterval(reloadWaitTimer);
        reloadWaitTimer = null;
      }
      if (!reloadSettleTimer) {
        reloadSettleTimer = setTimeout(() => {
          reloadSettleTimer = null;
          if (pendingHotReload && !bridge.hasActiveWork) {
            triggerHotReload("hot-reload", pendingReloadFiles);
          } else if (pendingHotReload) {
            scheduleReloadWhenIdle(250);
          }
        }, settleMs);
        reloadSettleTimer.unref();
      }
      return;
    }
    if (!reloadWaitTimer) {
      reloadWaitTimer = setInterval(() => {
        if (shuttingDown || !pendingHotReload) {
          if (reloadWaitTimer) {
            clearInterval(reloadWaitTimer);
            reloadWaitTimer = null;
          }
          return;
        }
        if (!bridge.hasActiveWork) {
          scheduleReloadWhenIdle(250);
        }
      }, 500);
      reloadWaitTimer.unref();
    }
  };

  const startSourceWatcher = () => {
    if (!hotReloadEnabled) return;
    try {
      sourceWatcher = NodeFS.watch(bridgeSrcDir, { persistent: false }, (_eventType, filename) => {
        const name = typeof filename === "string" ? filename : filename ? String(filename) : "";
        if (name && !isWatchedSourceName(name)) return;
        if (watchDebounceTimer) clearTimeout(watchDebounceTimer);
        watchDebounceTimer = setTimeout(() => {
          watchDebounceTimer = null;
          if (shuttingDown) return;
          const next = snapshotBridgeSources();
          const changed: Array<string> = [];
          for (const [file, sig] of next.entries()) {
            if (sourceSnapshot.get(file) !== sig) changed.push(file);
          }
          for (const file of sourceSnapshot.keys()) {
            if (!next.has(file)) changed.push(file);
          }
          sourceSnapshot = next;
          if (changed.length === 0) return;
          pendingHotReload = true;
          pendingReloadFiles = changed;
          console.error(`[eixo daemon] bridge source changed (${changed.join(", ")})`);
          broadcastEvent("daemon.update_pending", null, { files: changed });
          scheduleReloadWhenIdle(200);
        }, 350);
        watchDebounceTimer.unref();
      });
      sourceWatcher.on("error", () => {});
    } catch {}
  };

  const scheduleIdleExit = () => {
    if (idleShutdownTimer) {
      clearTimeout(idleShutdownTimer);
      idleShutdownTimer = null;
    }
    if (clients.size > 0 || DEFAULT_DAEMON_IDLE_MS <= 0) return;
    idleShutdownTimer = setTimeout(() => {
      idleShutdownTimer = null;
      if (clients.size > 0 || bridge.hasActiveWork) {
        scheduleIdleExit();
        return;
      }
      void shutdown("idle");
    }, DEFAULT_DAEMON_IDLE_MS);
    idleShutdownTimer.unref();
  };

  const dispatch = async (
    client: ClientConn,
    method: string,
    params: Record<string, unknown>,
  ): Promise<unknown> => {
    switch (method) {
      case "daemon.info": {
        const stats = await bridge.stats();
        return {
          ...stats,
          supportsReload: true,
          supportsRewind: true,
          supportsRollback: true,
          supportsBoundedFork: true,
          supportsExpectedMode: true,
          hotReloadEnabled,
        };
      }
      case "daemon.reload": {
        const force = params.force === true;
        if (bridge.hasActiveWork && !force) {
          pendingHotReload = true;
          pendingReloadFiles = ["manual"];
          broadcastEvent("daemon.update_pending", null, { files: ["manual"] });
          scheduleReloadWhenIdle(250);
          return { scheduled: true, reloadingNow: false };
        }
        const t = setTimeout(() => {
          triggerHotReload("manual-reload", ["manual"], force);
        }, 30);
        t.unref();
        return { scheduled: true, reloadingNow: true };
      }
      case "driver.list":
        if (params.probe === true) {
          return {
            drivers: await bridge.listDriversWithStatus({
              cwd: typeof params.cwd === "string" && params.cwd ? params.cwd : process.cwd(),
              fresh: params.fresh === true,
            }),
          };
        }
        return { drivers: bridge.listDrivers() };
      case "driver.probe":
        return bridge.probeDriver(String(params.driver ?? "antigravity"), String(params.cwd ?? process.cwd()));
      case "session.create": {
        const res = await bridge.createSession(params as Parameters<typeof bridge.createSession>[0]);
        if (Array.isArray(params.clientTools)) toolOwners.set(res.sessionId, client.id);
        adoptSession(client, res.sessionId);
        return res;
      }
      case "session.inspectContext":
        return bridge.inspectSessionContext(String(params.sessionId ?? ""));
      case "session.attach": {
        const sid = String(params.sessionId ?? "");
        if (!sid) {
          return { ok: false, attached: false, sessionId: "" };
        }
        const res = await bridge.attachSession(sid);
        if (res.attached) {
          if (params.readOnly === true) {
            if (!client.sessionIds.has(sid)) client.viewerSessionIds.add(sid);
          } else {
            adoptSession(client, sid);
          }
          return { ok: true, attached: true, sessionId: sid, session: res.session };
        }
        return { ok: false, attached: false, sessionId: sid };
      }
      case "auth.status":
        return bridge.authStatus(String(params.driver ?? "antigravity"), String(params.cwd ?? process.cwd()));
      case "auth.start":
        return bridge.authStart({
          driver: String(params.driver ?? "cursor"),
          ...(typeof params.sessionId === "string" && params.sessionId ? { sessionId: params.sessionId } : {}),
          ...(typeof params.cwd === "string" && params.cwd ? { cwd: params.cwd } : {}),
        });
      case "auth.cancel":
        return bridge.authCancel({
          driver: String(params.driver ?? "cursor"),
          flowId: String(params.flowId ?? ""),
          ...(typeof params.sessionId === "string" && params.sessionId ? { sessionId: params.sessionId } : {}),
        });
      case "auth.logout":
        return bridge.authLogout({
          driver: String(params.driver ?? "cursor"),
          ...(typeof params.sessionId === "string" && params.sessionId ? { sessionId: params.sessionId } : {}),
          ...(typeof params.cwd === "string" && params.cwd ? { cwd: params.cwd } : {}),
        });
      case "session.close": {
        const sid = String(params.sessionId ?? "");
        client.sessionIds.delete(sid);
        // Another pane may have the same session open; leaving must not end it there.
        if (hasClientForSession(sid)) return { ok: true };
        cancelOrphanTimer(sid);
        return bridge.closeSession(sid);
      }
      case "session.warm":
        return bridge.warmSession({ sessionId: String(params.sessionId ?? "") });
      case "turn.start": {
        const sid = String(params.sessionId ?? "");
        const hadClient = sid ? hasClientForSession(sid) : true;
        const alreadyAdopted = sid ? client.sessionIds.has(sid) : true;
        if (sid) cancelOrphanTimer(sid);
        if (sid && !alreadyAdopted && clients.has(client.id)) {
          client.sessionIds.add(sid);
        }
        try {
          const res = await bridge.startTurn(params as Parameters<typeof bridge.startTurn>[0]);
          if (sid) adoptSession(client, sid);
          return res;
        } catch (err) {
          if (sid && !alreadyAdopted) client.sessionIds.delete(sid);
          if (sid && !hadClient && !hasClientForSession(sid)) scheduleOrphanClose(sid);
          throw err;
        }
      }
      case "turn.resume": {
        const sid = String(params.sessionId ?? "");
        const hadClient = sid ? hasClientForSession(sid) : true;
        const alreadyAdopted = sid ? client.sessionIds.has(sid) : true;
        if (sid) cancelOrphanTimer(sid);
        if (sid && !alreadyAdopted && clients.has(client.id)) {
          client.sessionIds.add(sid);
        }
        try {
          const res = await bridge.resumeTurn(params as Parameters<typeof bridge.resumeTurn>[0]);
          if (sid) adoptSession(client, sid);
          return res;
        } catch (err) {
          if (sid && !alreadyAdopted) client.sessionIds.delete(sid);
          if (sid && !hadClient && !hasClientForSession(sid)) scheduleOrphanClose(sid);
          throw err;
        }
      }
      case "turn.cancelRecovery":
        return bridge.cancelRecovery(params as Parameters<typeof bridge.cancelRecovery>[0]);
      case "turn.steer":
        return bridge.steerTurn(params as Parameters<typeof bridge.steerTurn>[0]);
      case "turn.interrupt":
        return bridge.interruptTurn(params as Parameters<typeof bridge.interruptTurn>[0]);
      case "session.setClientTools": {
        const sid = String(params.sessionId ?? "");
        const res = await bridge.setClientTools(params as Parameters<typeof bridge.setClientTools>[0]);
        if (clients.has(client.id)) toolOwners.set(sid, client.id);
        return res;
      }
      case "client_tool.result":
        return bridge.answerClientTool(params as Parameters<typeof bridge.answerClientTool>[0]);
      case "session.setRecoveryConfig":
        return bridge.setRecoveryConfig(params as Parameters<typeof bridge.setRecoveryConfig>[0]);
      case "request.respond":
        return bridge.respondToRequest(params as Parameters<typeof bridge.respondToRequest>[0]);
      case "item.detail":
        return bridge.getItemDetail(String(params.sessionId ?? ""), String(params.itemId ?? ""));
      case "workspace.files":
        return bridge.workspaceFiles(String(params.cwd ?? process.cwd()), String(params.query ?? ""));
      case "model.select":
        return bridge.selectModel(params as Parameters<typeof bridge.selectModel>[0]);
      case "mode.set":
        return bridge.setMode(params as Parameters<typeof bridge.setMode>[0]);
      case "permissions.set":
        return bridge.setPermissions(params as Parameters<typeof bridge.setPermissions>[0]);
      case "permission.toolCall": {
        // The hook goes away when the harness stops the tool. Then nobody is left to answer.
        return bridge.checkToolCall(params, whileConnected(client.socket));
      }
      case "secret.askpass":
        return bridge.askpass(params, whileConnected(client.socket));
      case "secret.pkexec":
        return bridge.pkexecAgent(params, whileConnected(client.socket));
      case "slash.list":
        return bridge.listSlash(params as Parameters<typeof bridge.listSlash>[0]);
      case "mcp.list":
        return bridge.listMcp(params as Parameters<typeof bridge.listMcp>[0]);
      case "mcp.toggle":
        return bridge.toggleMcp(params as Parameters<typeof bridge.toggleMcp>[0]);
      case "rules.list":
        return bridge.listRules(params as Parameters<typeof bridge.listRules>[0]);
      case "rules.toggle":
        return bridge.toggleRule(params as Parameters<typeof bridge.toggleRule>[0]);
      case "skills.list":
        return bridge.listSkills(params as Parameters<typeof bridge.listSkills>[0]);
      case "skills.toggle":
        return bridge.toggleSkill(params as Parameters<typeof bridge.toggleSkill>[0]);
      case "skills.refreshUsage":
        return bridge.refreshSkillsUsage(params as Parameters<typeof bridge.refreshSkillsUsage>[0]);
      case "skills.delete":
        return bridge.deleteSkill(params as Parameters<typeof bridge.deleteSkill>[0]);
      case "skills.dedup":
        return bridge.dedupSkill(params as Parameters<typeof bridge.dedupSkill>[0]);
      case "skills.dedupAll":
        return bridge.dedupAllSkills(params as Parameters<typeof bridge.dedupAllSkills>[0]);
      case "skills.checkUpdates":
        return bridge.checkSkillsUpdates(params as Parameters<typeof bridge.checkSkillsUpdates>[0]);
      case "skills.update":
        return bridge.updateSkill(params as Parameters<typeof bridge.updateSkill>[0]);
      case "session.compact":
        return bridge.compactSession(params as Parameters<typeof bridge.compactSession>[0]);
      case "session.setCompactionConfig":
        return bridge.setCompactionConfig(params as Parameters<typeof bridge.setCompactionConfig>[0]);
      case "session.rename":
        return bridge.renameSession(params as Parameters<typeof bridge.renameSession>[0]);
      case "session.rewind":
        return bridge.rewindSession({
          ...(params as Parameters<typeof bridge.rewindSession>[0]),
          rollbackFiles: false,
        });
      case "session.rollback":
        return bridge.rewindSession({
          ...(params as Parameters<typeof bridge.rewindSession>[0]),
          rollbackFiles: true,
        });
      case "session.fork": {
        const oldSid = String(params.sessionId ?? "");
        const hadTools = toolOwners.has(oldSid);
        const otherClientAttached =
          Boolean(oldSid) &&
          Array.from(clients.values()).some((c) => c.id !== client.id && c.sessionIds.has(oldSid));
        const forkParams = {
          ...(params as Parameters<typeof bridge.forkSession>[0]),
          ...(otherClientAttached ? { closeSource: false } : {}),
        };
        const res = await bridge.forkSession(forkParams);
        if (params.closeSource !== false && res.sessionId !== oldSid) {
          client.sessionIds.delete(oldSid);
        }
        if (hadTools && clients.has(client.id)) toolOwners.set(res.sessionId, client.id);
        adoptSession(client, res.sessionId);
        return res;
      }
      case "session.switchHarness": {
        const oldSid = String(params.sessionId ?? "");
        const hadTools = toolOwners.has(oldSid);
        const res = await bridge.switchHarness(params as Parameters<typeof bridge.switchHarness>[0]);
        if (res.sessionId !== oldSid) {
          client.sessionIds.delete(oldSid);
        }
        if (hadTools && clients.has(client.id)) toolOwners.set(res.sessionId, client.id);
        adoptSession(client, res.sessionId);
        return res;
      }
      case "usage.summary":
        return bridge.usageSummary(params as Parameters<typeof bridge.usageSummary>[0]);
      case "command.subscribe":
        bridge.subscribeCommand(client.id, String(params.sessionId ?? ""), String(params.itemId ?? ""));
        return { ok: true };
      case "command.unsubscribe":
        bridge.unsubscribeCommand(client.id, String(params.sessionId ?? ""), String(params.itemId ?? ""));
        return { ok: true };
      case "background.stop":
        return bridge.stopBackgroundTask({
          sessionId: String(params.sessionId ?? ""),
          taskId: String(params.taskId ?? ""),
        });
      case "subagent.stop":
        return bridge.stopSubagent({
          sessionId: String(params.sessionId ?? ""),
          subagentId: String(params.subagentId ?? ""),
        });
      case "subagent.external.upsert":
        return bridge.upsertExternalSubagent(
          params as Parameters<typeof bridge.upsertExternalSubagent>[0],
        );
      case "subagent.external.stop":
        return bridge.stopSubagent({
          sessionId: bridge.resolveSessionId(
            typeof params.sessionId === "string" ? params.sessionId : undefined,
            typeof params.threadId === "string" ? params.threadId : undefined,
          ),
          subagentId: String(params.subagentId ?? ""),
          ...(typeof params.status === "string" ? { status: params.status } : {}),
          ...(typeof params.summary === "string" ? { summary: params.summary } : {}),
        });
      case "subagent.external.list":
        return bridge.listExternalSubagents({
          ...(typeof params.sessionId === "string" ? { sessionId: params.sessionId } : {}),
          ...(typeof params.threadId === "string" ? { threadId: params.threadId } : {}),
        });
      default:
        throw new Error(`Unknown RPC method: ${method}`);
    }
  };

  const server = NodeNet.createServer((socket) => {
    if (idleShutdownTimer) {
      clearTimeout(idleShutdownTimer);
      idleShutdownTimer = null;
    }
    const client: ClientConn = {
      id: `c${nextClientId++}`,
      socket,
      sessionIds: new Set(),
      viewerSessionIds: new Set(),
    };
    clients.set(client.id, client);

    const handleLine = (line: string) => {
      let req: { id?: number; method?: string; params?: Record<string, unknown> };
      try {
        req = JSON.parse(line);
        if (!req || typeof req !== "object") throw new Error("expected a request object");
      } catch (err) {
        sendLine(socket, {
          id: 0,
          error: { code: -32700, message: `Invalid JSON: ${String(err)}` },
        });
        return;
      }
      const reqId = typeof req.id === "number" ? req.id : 0;
      const method = typeof req.method === "string" ? req.method : "";
      const params = req.params && typeof req.params === "object" ? req.params : {};
      void dispatch(client, method, params)
        .then((result) => sendLine(socket, { id: reqId, result }))
        .catch((err) => {
          const detail = formatRpcError(err);
          console.error(`[eixo daemon] RPC ${method} failed:`, err);
          sendLine(socket, { id: reqId, error: { code: -32000, message: detail } });
        });
    };

    const MAX_LINE_BYTES = 16 * 1024 * 1024;
    // The start of a line whose end has not come yet. Kept in pieces: a prompt with images comes in
    // hundreds of chunks, and looking through all of them again for each one blocks every pane.
    let pieces: Array<string> = [];
    let pieceBytes = 0;
    socket.setEncoding("utf8");
    socket.on("data", (chunk: string) => {
      let start = 0;
      while (!socket.destroyed) {
        const nl = chunk.indexOf("\n", start);
        const piece = chunk.slice(start, nl === -1 ? undefined : nl);
        pieces.push(piece);
        pieceBytes += Buffer.byteLength(piece, "utf8");
        if (pieceBytes > MAX_LINE_BYTES) {
          // The request id is unknown, so disconnecting is the only way to fail the caller.
          pieces = [];
          console.error("[eixo daemon] client sent a line over 16 MB; disconnecting it");
          socket.destroy();
          return;
        }
        if (nl === -1) return;
        const line = pieces.join("").trim();
        pieces = [];
        pieceBytes = 0;
        start = nl + 1;
        if (line.length > 0) handleLine(line);
      }
    });

    let closed = false;
    const onClose = () => {
      if (closed) return;
      closed = true;
      bridge.unsubscribeClient(client.id);
      clients.delete(client.id);
      for (const [sid, owner] of toolOwners) {
        if (owner !== client.id) continue;
        toolOwners.delete(sid);
        bridge.rejectClientCalls(sid, NO_TOOL_OWNER);
      }
      for (const sid of client.sessionIds) scheduleOrphanClose(sid);
      if (clients.size > 0) return;
      scheduleIdleExit();
      // Bypass for all belongs to the terminals that asked for it. One that comes back asks again.
      void bridge.endBypassAll().catch(() => {});
    };
    socket.on("error", () => socket.destroy());
    socket.once("close", onClose);
  });

  const shutdown = async (reason: string) => {
    if (shuttingDown) return;
    shuttingDown = true;
    console.error(`[eixo daemon] shutting down (${reason})`);
    if (watchDebounceTimer) clearTimeout(watchDebounceTimer);
    if (reloadWaitTimer) clearInterval(reloadWaitTimer);
    if (reloadSettleTimer) clearTimeout(reloadSettleTimer);
    try {
      sourceWatcher?.close();
    } catch {}
    sourceWatcher = null;
    for (const t of orphanTimers.values()) clearTimeout(t);
    orphanTimers.clear();
    const forceExit = setTimeout(() => process.exit(0), 5_000);
    forceExit.unref();
    server.close();
    // Unlink our own socket BEFORE closing clients/disposing so a newly spawned replacement
    // daemon can immediately bind paths.socketPath without racing against our cleanup.
    unlinkOwnedSocket();
    for (const c of clients.values()) c.socket.destroy();
    clients.clear();
    await bridge.dispose().catch((err) => console.error("[eixo daemon] dispose failed:", err));
    clearTimeout(forceExit);
    process.exit(0);
  };

  process.once("SIGTERM", () => void shutdown("SIGTERM"));
  process.once("SIGINT", () => void shutdown("SIGINT"));

  const prevMask = process.umask(0o077);
  const onListenError = (err: Error) => {
    process.umask(prevMask);
    console.error("[eixo daemon] server error:", err);
    process.exit(1);
  };
  server.once("error", onListenError);
  server.listen(paths.socketPath, () => {
    process.umask(prevMask);
    server.off("error", onListenError);
    server.on("error", (err) => console.error("[eixo daemon] server error:", err));
    NodeFS.chmodSync(paths.socketPath, 0o600);
    try {
      ownedSocketIno = NodeFS.statSync(paths.socketPath).ino;
    } catch {}
    console.error(`[eixo daemon] pid=${process.pid} listening on ${paths.socketPath}`);
    // One daemon serves every pane, so a stray error in one session is logged rather than fatal.
    process.on("uncaughtException", (err) => console.error("[eixo daemon] uncaught exception:", err));
    process.on("unhandledRejection", (err) => console.error("[eixo daemon] unhandled rejection:", err));
    startSourceWatcher();
    scheduleIdleExit();
  });
}

main().catch((err) => {
  console.error("[eixo daemon] fatal:", err);
  process.exit(1);
});
