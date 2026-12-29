// A home, a project and a daemon of their own for the recording, so nothing of the person who records it is
// read, shown or changed.
import { execFileSync, spawn, spawnSync } from "node:child_process";
import * as NodeNet from "node:net";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

import { here } from "./term.mjs";

export const REPO = here("../../..");
export const EIXO = NodePath.join(REPO, "target/release/eixo");

/** Short, because the path of a socket may not be long. */
export const ROOT = NodePath.join(NodeOS.tmpdir(), `eixo-video-${process.getuid?.() ?? "user"}`);

const dir = (...parts) => {
  const path = NodePath.join(ROOT, ...parts);
  NodeFS.mkdirSync(path, { recursive: true, mode: 0o700 });
  return path;
};

export const paths = {
  home: NodePath.join(ROOT, "home"),
  config: NodePath.join(ROOT, "config"),
  data: NodePath.join(ROOT, "data"),
  cache: NodePath.join(ROOT, "cache"),
  run: NodePath.join(ROOT, "run"),
  bin: NodePath.join(ROOT, "bin"),
  project: NodePath.join(ROOT, "home", "tides"),
  socket: NodePath.join(ROOT, "run", "eixo.sock"),
};

/** The variables of everything that runs in the recording. */
export function environment(extra = {}) {
  const systemPath = ["/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/opt/homebrew/bin"];
  return {
    HOME: paths.home,
    USER: "you",
    LOGNAME: "you",
    SHELL: "/bin/sh",
    LANG: "en_US.UTF-8",
    TZ: "Europe/Lisbon",
    TERM: "xterm-256color",
    COLORTERM: "truecolor",
    // Our stand-ins for `sudo` and the like come first, then the Node that runs this.
    PATH: [paths.bin, NodePath.dirname(process.execPath), ...systemPath].join(":"),
    XDG_CONFIG_HOME: NodePath.join(paths.home, ".config"),
    XDG_DATA_HOME: NodePath.join(paths.home, ".local/share"),
    XDG_CACHE_HOME: NodePath.join(paths.home, ".cache"),
    XDG_RUNTIME_DIR: paths.run,
    EIXO_CONFIG_DIR: paths.config,
    EIXO_DATA_DIR: paths.data,
    EIXO_CACHE_DIR: paths.cache,
    EIXO_SOCKET: paths.socket,
    EIXO_HOT_RELOAD: "0",
    // Images are sent as to Kitty. The video draws them.
    EIXO_FORCE_KITTY: "1",
    EIXO_VIDEO_ROOT: ROOT,
    EIXO_VIDEO_BIN: paths.bin,
    // A session whose terminal went away is kept, so another one can take it up.
    EIXO_ORPHAN_GRACE_MS: "600000",
    GIT_CONFIG_GLOBAL: NodePath.join(paths.home, ".gitconfig"),
    GIT_CONFIG_NOSYSTEM: "1",
    ...extra,
  };
}

const git = (...args) => execFileSync("git", args, { cwd: paths.project, env: environment(), stdio: "pipe" });

/** Ends the daemon of an earlier recording and starts from nothing. */
export function reset() {
  stopDaemon();
  NodeFS.rmSync(ROOT, { recursive: true, force: true });
  for (const path of Object.values(paths)) if (!path.endsWith(".sock")) dir(NodePath.relative(ROOT, path));
}

/** The project of the story, as a repository with one commit. */
export function project(files) {
  NodeFS.writeFileSync(
    NodePath.join(paths.home, ".gitconfig"),
    "[user]\n\tname = You\n\temail = you@example.com\n[init]\n\tdefaultBranch = main\n",
  );
  for (const [name, content] of Object.entries(files)) {
    const path = NodePath.join(paths.project, name);
    NodeFS.mkdirSync(NodePath.dirname(path), { recursive: true });
    NodeFS.writeFileSync(path, content);
  }
  git("init", "-q");
  git("add", "-A");
  git("commit", "-q", "-m", "Tide tables for Faro");
}

/** A program on the PATH of the recording. */
export function program(name, script) {
  NodeFS.writeFileSync(NodePath.join(paths.bin, name), script, { mode: 0o755 });
}

export function writeConfig(name, value) {
  const path = NodePath.join(paths.config, name);
  NodeFS.mkdirSync(NodePath.dirname(path), { recursive: true });
  NodeFS.writeFileSync(path, typeof value === "string" ? value : `${JSON.stringify(value, null, 2)}\n`);
}

const DAEMON = here("../daemon/entry.ts");

const listening = () =>
  new Promise((resolve) => {
    const socket = NodeNet.createConnection(paths.socket);
    socket.once("connect", () => (socket.destroy(), resolve(true)));
    socket.once("error", () => resolve(false));
  });

/** Starts eixo's daemon with the harnesses of the video, and waits until it takes connections. */
export async function startDaemon(extra = {}) {
  NodeFS.mkdirSync(NodePath.join(paths.data, "logs"), { recursive: true, mode: 0o700 });
  const log = NodeFS.openSync(NodePath.join(paths.data, "logs", "daemon.log"), "a", 0o600);
  const child = spawn("node", ["--max-old-space-size=256", DAEMON], {
    cwd: paths.home,
    env: environment(extra),
    stdio: ["ignore", log, log],
    detached: true,
  });
  child.unref();
  const deadline = Date.now() + 20_000;
  while (!(await listening())) {
    if (child.exitCode !== null) throw new Error(`the daemon ended (${child.exitCode})\n${daemonLog()}`);
    if (Date.now() > deadline) throw new Error(`the daemon did not start\n${daemonLog()}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

export function stopDaemon() {
  // Only the daemon whose socket is in our folder.
  spawnSync("pkill", ["-f", DAEMON], { stdio: "ignore" });
  NodeFS.rmSync(paths.socket, { force: true });
}

export function daemonLog() {
  try {
    return NodeFS.readFileSync(NodePath.join(paths.data, "logs", "daemon.log"), "utf8");
  } catch {
    return "";
  }
}
