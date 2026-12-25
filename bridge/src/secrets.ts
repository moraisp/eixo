// Secrets the user types for a command: a sudo password, a token, a key. The agent never sees one. It
// names a command (`run_with_secret`), or its command asks through one of our stand-ins for askpass,
// sudo and pkexec (see secretHelper.ts). Nothing in here writes a secret to a log or an event.
import { execFileSync, spawn } from "node:child_process";
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

export type SecretDelivery = "sudo" | "stdin" | "env" | "file";

export interface SecretCommand {
  /** What the user is asked for, such as "npm token". */
  readonly label: string;
  /** The agent's own words. */
  readonly reason: string;
  readonly argv: ReadonlyArray<string>;
  /** The file that runs, after looking `argv[0]` up. */
  readonly program: string;
  readonly cwd: string;
  readonly delivery: SecretDelivery;
  readonly envName: string | null;
  readonly timeoutMs: number;
  readonly script: ScriptPreview | null;
}

/** A script the command runs, as it was when the user saw it. */
export interface ScriptPreview {
  readonly path: string;
  readonly text: string;
  readonly truncated: boolean;
  readonly sha256: string;
}

export const RUN_WITH_SECRET_TOOL = {
  name: "run_with_secret",
  description:
    "Run one command that needs a sudo password, token or key. The user sees the exact command, types the secret in a private card, and you get the output without it. Never ask for a secret in chat. Use this instead of sudo or pkexec.",
  inputSchema: {
    type: "object",
    properties: {
      argv: {
        type: "array",
        items: { type: "string" },
        minItems: 1,
        description: "Program and arguments; no shell. Leave out sudo. For delivery 'file', put {secret_file} where its path goes.",
      },
      delivery: {
        type: "string",
        enum: ["sudo", "stdin", "env", "file"],
        description: "How the command gets it: run as root with the user's password, as one line on stdin, in env_name, or as a temporary file.",
      },
      label: { type: "string", description: "What to type, such as 'npm token'. Not needed for sudo." },
      reason: { type: "string", description: "Why, for the user: what the command does and changes." },
      env_name: { type: "string", description: "Variable for delivery 'env'." },
      cwd: { type: "string" },
      timeout_seconds: { type: "integer", minimum: 1, maximum: 3600 },
    },
    required: ["argv", "delivery", "reason"],
  },
} as const;

/** Where the system's own sudo and pkexec are, whatever PATH says. */
export const SYSTEM_PATH = "/run/wrappers/bin:/usr/bin:/bin:/usr/local/bin";
const SECRET_FILE = "{secret_file}";
const SECRET_DIR_PREFIX = "secret-";
const DEFAULT_TIMEOUT_MS = 10 * 60_000;
const MAX_SCRIPT_BYTES = 256 * 1024;
const MAX_PREVIEW_CHARS = 16_000;
const MAX_OUTPUT_BYTES = 1024 * 1024;
const MAX_ARGV_CHARS = 32_000;
/** Variables that change what runs, rather than give it a secret. */
const UNSAFE_ENV = /^(?:PATH|HOME|SHELL|IFS|ENV|BASH_ENV|PWD|LD_.*|DYLD_.*|NODE_OPTIONS|PYTHON(?:PATH|STARTUP|HOME)|PERL5?(?:LIB|OPT)|RUBY(?:LIB|OPT)|GIT_.*|SUDO_.*|SSH_.*|T3_.*|T3CODE_.*|EIXO_.*)$/u;
const INTERPRETER = /^(?:(?:ba|z|da|k|fi)?sh|python[\d.]*|node|perl|ruby|php|lua[\d.]*)$/u;

/** The file that `name` runs, as the shell would find it. */
export function findProgram(name: string, cwd: string, searchPath = process.env.PATH ?? ""): string | null {
  const candidates = name.includes("/")
    ? [NodePath.resolve(cwd, name)]
    : searchPath.split(":").filter(Boolean).map((dir) => NodePath.join(dir, name));
  return (
    candidates.find((path) => {
      try {
        NodeFS.accessSync(path, NodeFS.constants.X_OK);
        return NodeFS.statSync(path).isFile();
      } catch {
        return false;
      }
    }) ?? null
  );
}

/** Reads a script without following a link at its end. Null when it is no readable text file. */
export function readScript(path: string): ScriptPreview | null {
  let fd: number | null = null;
  try {
    fd = NodeFS.openSync(path, NodeFS.constants.O_RDONLY | NodeFS.constants.O_NOFOLLOW | NodeFS.constants.O_NONBLOCK);
    const stat = NodeFS.fstatSync(fd);
    if (!stat.isFile() || stat.size > MAX_SCRIPT_BYTES) return null;
    const bytes = NodeFS.readFileSync(fd);
    if (bytes.includes(0)) return null;
    const text = bytes.toString("utf8");
    return {
      path,
      text: text.slice(0, MAX_PREVIEW_CHARS),
      truncated: text.length > MAX_PREVIEW_CHARS,
      sha256: NodeCrypto.createHash("sha256").update(bytes).digest("hex"),
    };
  } catch {
    return null;
  } finally {
    if (fd !== null) NodeFS.closeSync(fd);
  }
}

/** The script behind a command: its program, or the first file it hands to an interpreter. */
function scriptOf(program: string, argv: ReadonlyArray<string>, cwd: string): ScriptPreview | null {
  const name = NodePath.basename(program);
  if (INTERPRETER.test(name)) {
    // With these the code is an argument, which the card shows in full.
    const code = /sh$|^python/u.test(name) ? /^-[a-zA-Z]*c$/u : /^(?:-[a-zA-Z]*[eErp]|--eval.*|--print.*)$/u;
    const file = argv.slice(1).find((arg) => !arg.startsWith("-"));
    return file && !argv.some((arg) => code.test(arg)) ? readScript(NodePath.resolve(cwd, file)) : null;
  }
  const script = readScript(program);
  return script?.text.startsWith("#!") ? script : null;
}

/** Checks what the agent asked for. Throws with a text that tells it what to change. */
export function parseSecretCommand(input: Record<string, unknown>, sessionCwd: string): SecretCommand {
  const str = (value: unknown) => (typeof value === "string" ? value.trim() : "");
  let argv = Array.isArray(input.argv) ? input.argv : [];
  if (argv.length === 0 || !argv.every((arg) => typeof arg === "string" && !arg.includes("\0"))) {
    throw new Error("argv must be a list of strings: the program and its arguments.");
  }
  if (argv.join(" ").length > MAX_ARGV_CHARS) throw new Error("argv is too long for the user to check. Put it in a script.");
  const delivery = str(input.delivery) as SecretDelivery;
  if (!["sudo", "stdin", "env", "file"].includes(delivery)) {
    throw new Error("delivery must be sudo, stdin, env or file.");
  }
  if (delivery === "sudo" && /^(?:.*\/)?(?:sudo|pkexec)$/u.test(argv[0])) {
    if (argv.length < 2 || argv[1].startsWith("-")) throw new Error("Leave sudo and its options out of argv.");
    argv = argv.slice(1);
  }
  const cwd = NodePath.resolve(sessionCwd, str(input.cwd) || ".");
  if (!NodeFS.statSync(cwd, { throwIfNoEntry: false })?.isDirectory()) throw new Error(`No such folder: ${cwd}`);
  const program = findProgram(argv[0], cwd);
  if (!program) throw new Error(`Program not found: ${argv[0]}`);
  const envName = str(input.env_name) || null;
  if (delivery === "env") {
    if (!envName || !/^[A-Za-z_][A-Za-z0-9_]*$/u.test(envName)) throw new Error("delivery env needs env_name.");
    if (UNSAFE_ENV.test(envName)) throw new Error(`${envName} changes how programs run, so it cannot carry a secret.`);
  }
  if (delivery === "file" && !argv.some((arg: string) => arg.includes(SECRET_FILE))) {
    throw new Error(`Put ${SECRET_FILE} in argv where the path of the secret goes.`);
  }
  const reason = str(input.reason);
  if (!reason) throw new Error("reason is missing: tell the user what the command does.");
  const seconds = typeof input.timeout_seconds === "number" ? input.timeout_seconds : 0;
  return {
    label: delivery === "sudo" ? "sudo password" : str(input.label) || "secret",
    reason,
    argv,
    program,
    cwd,
    delivery,
    envName: delivery === "env" ? envName : null,
    timeoutMs: seconds > 0 ? Math.min(seconds, 3600) * 1000 : DEFAULT_TIMEOUT_MS,
    script: scriptOf(program, argv, cwd),
  };
}

/** What the card shows next to the field. Only `prompt` and `reason` can be the agent's words. */
export interface SecretRequest {
  /** The agent's tool, the real sudo, polkit, or some other program that ran our askpass. */
  readonly from: "tool" | "sudo" | "polkit" | "program";
  readonly argv: ReadonlyArray<string>;
  readonly program: string | null;
  /** How the value travels, and to whom. */
  readonly goesTo: string;
  readonly masked: boolean;
  readonly again: boolean;
  readonly chain: ReadonlyArray<string>;
  readonly warnings: ReadonlyArray<string>;
  readonly script: ScriptPreview | null;
}

/** The card for a command of `run_with_secret`. */
export function secretRequestFor(command: SecretCommand, again = false): SecretRequest {
  const name = NodePath.basename(command.program);
  return {
    from: "tool",
    argv: command.argv,
    program: command.program,
    goesTo: {
      sudo: "sudo, for this one command",
      stdin: `${name}, on its standard input`,
      env: `${name}, as the variable ${command.envName}`,
      file: `${name}, in a file that is deleted when it ends`,
    }[command.delivery],
    masked: true,
    again,
    chain: [],
    warnings: secretWarnings(command),
    script: command.script,
  };
}

/** What the user should know before typing, beyond the command itself. */
function secretWarnings(command: SecretCommand): ReadonlyArray<string> {
  const warnings: Array<string> = [];
  if (command.delivery === "sudo") warnings.push("Runs as root.");
  else warnings.push(`${NodePath.basename(command.program)} can read what you type, and so can anything it starts.`);
  if (command.delivery === "env") warnings.push("Your other programs can see its environment while it runs.");
  if (INTERPRETER.test(NodePath.basename(command.program)) && !command.script) {
    warnings.push("Runs code from its arguments. Read them to the end.");
  }
  if (command.script?.truncated) warnings.push("The script is longer than what is shown.");
  return warnings;
}

/** Blanks a secret out of `output`, also where it was encoded on the way. */
export function redactSecret(output: string, secret: Buffer): string {
  const plain = secret.toString("utf8");
  if (plain === "") return output;
  const forms = new Set([plain]);
  if (plain.length >= 4) {
    forms.add(encodeURIComponent(plain));
    forms.add(JSON.stringify(plain).slice(1, -1));
    forms.add(secret.toString("hex"));
    // Inside a longer text, base64 depends on where the secret starts. Its middle part does not vary.
    for (const offset of [0, 1, 2]) {
      const encoded = Buffer.concat([Buffer.alloc(offset), secret]).toString("base64").replace(/=+$/u, "");
      const steady = encoded.slice(offset === 0 ? 0 : offset + 1, (offset + secret.length) % 3 === 0 ? undefined : -1);
      if (steady.length >= 4) {
        forms.add(steady);
        forms.add(steady.replaceAll("+", "-").replaceAll("/", "_"));
      }
    }
  }
  return [...forms]
    .sort((a, b) => b.length - a.length)
    .reduce((text, form) => text.replaceAll(form, "[secret]"), output);
}

export interface SecretRunResult {
  readonly output: string;
  readonly exitCode: number | null;
  readonly ending: "exited" | "timed out" | "stopped";
  /** sudo did not take the password, so the command never started. */
  readonly wrongPassword?: boolean;
}

/** One-time passwords for our own `sudo -A`, by ticket. */
export class SecretTickets {
  readonly #open = new Map<string, Buffer>();
  readonly #askedAgain = new Set<string>();

  issue(secret: Buffer): string {
    const ticket = NodeCrypto.randomBytes(24).toString("hex");
    this.#open.set(ticket, secret);
    return ticket;
  }

  /** Each ticket works once, so sudo cannot try a wrong password again and again. */
  redeem(ticket: string): Buffer | null {
    const secret = this.#open.get(ticket) ?? null;
    if (!this.#open.delete(ticket)) this.#askedAgain.add(ticket);
    return secret;
  }

  /** Ends a ticket. True if sudo came back for another try, so the password was wrong. */
  revoke(ticket: string): boolean {
    this.#open.delete(ticket);
    return this.#askedAgain.delete(ticket);
  }
}

/** Runs the command with the secret and returns its output without it. */
export async function runWithSecret(
  command: SecretCommand,
  secret: Buffer,
  options: { readonly askpass: string; readonly tickets: SecretTickets; readonly tempDir: string; readonly signal?: AbortSignal; readonly sudo?: string },
): Promise<SecretRunResult> {
  // What the user approved is what must run.
  if (command.script && readScript(command.script.path)?.sha256 !== command.script.sha256) {
    throw new Error(`${command.script.path} changed after the user saw it, so it did not run.`);
  }
  const env: NodeJS.ProcessEnv = { ...process.env };
  let [file, ...args] = [command.program, ...command.argv.slice(1)];
  let ticket: string | null = null;
  let secretDir: string | null = null;
  try {
    if (command.delivery === "sudo") {
      const sudo = options.sudo ?? findProgram("sudo", "/", SYSTEM_PATH);
      if (!sudo) throw new Error("sudo is not installed.");
      ticket = options.tickets.issue(secret);
      env.SUDO_ASKPASS = options.askpass;
      env.EIXO_SECRET_TICKET = ticket;
      // With -k sudo neither uses nor renews a remembered login: one password, one command.
      args = ["-A", "-k", "--", file, ...args];
      file = sudo;
    } else if (command.delivery === "env") {
      env[command.envName!] = secret.toString("utf8");
    } else if (command.delivery === "file") {
      secretDir = NodeFS.mkdtempSync(NodePath.join(options.tempDir, SECRET_DIR_PREFIX));
      const path = NodePath.join(secretDir, "secret");
      NodeFS.writeFileSync(path, secret, { mode: 0o600, flag: "wx" });
      args = args.map((arg) => arg.replaceAll(SECRET_FILE, path));
    }
    const result = await run(file, args, command, env, secret, options.signal);
    return ticket ? { ...result, wrongPassword: options.tickets.revoke(ticket) } : result;
  } finally {
    if (ticket) options.tickets.revoke(ticket);
    if (secretDir) NodeFS.rmSync(secretDir, { recursive: true, force: true });
  }
}

function run(
  file: string,
  args: ReadonlyArray<string>,
  command: SecretCommand,
  env: NodeJS.ProcessEnv,
  secret: Buffer,
  signal?: AbortSignal,
): Promise<SecretRunResult> {
  return new Promise((resolve, reject) => {
    // Without a terminal no program can ask past us, and its own group lets us stop its children.
    const child = spawn(file, args, { cwd: command.cwd, env, detached: true, stdio: ["pipe", "pipe", "pipe"] });
    const chunks: Array<Buffer> = [];
    let size = 0;
    let dropped = false;
    let ending: SecretRunResult["ending"] = "exited";
    const collect = (chunk: Buffer) => {
      size += chunk.length;
      if (size > MAX_OUTPUT_BYTES) dropped = true;
      else chunks.push(chunk);
    };
    const stop = (why: SecretRunResult["ending"]) => {
      ending = why;
      const kill = (name: NodeJS.Signals) => {
        try {
          process.kill(-child.pid!, name);
        } catch {}
      };
      kill("SIGTERM");
      setTimeout(() => {
        kill("SIGKILL");
        setTimeout(giveUp, 1_000).unref();
      }, 3_000).unref();
    };
    const timer = setTimeout(() => stop("timed out"), command.timeoutMs);
    const onAbort = () => stop("stopped");
    signal?.addEventListener("abort", onAbort, { once: true });
    if (signal?.aborted) onAbort();
    child.stdout.on("data", collect);
    child.stderr.on("data", collect);
    child.stdin.on("error", () => {});
    child.stdin.end(command.delivery === "stdin" ? Buffer.concat([secret, Buffer.from("\n")]) : undefined);
    let settled = false;
    const settle = (done: () => void) => {
      // The caller wipes the secret afterwards, so a later end could not be redacted any more.
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
      done();
    };
    const finish = (exitCode: number | null, note = "") =>
      settle(() => {
        const output = redactSecret(Buffer.concat(chunks).toString("utf8"), secret);
        resolve({ output: `${output}${dropped ? "\n[output cut at 1 MB]" : ""}${note}`, exitCode, ending });
      });
    // We may not signal what sudo runs as root, nor find what left the group. The agent must not wait for it.
    const giveUp = () => {
      if (settled) return;
      child.stdout.destroy();
      child.stderr.destroy();
      child.unref();
      finish(null, "\n[it could not be stopped and may still run]");
    };
    child.on("error", (err) => settle(() => reject(err)));
    child.on("close", (exitCode) => finish(exitCode));
  });
}

const statOf = (pid: number): ReadonlyArray<string> =>
  NodeFS.readFileSync(`/proc/${pid}/stat`, "utf8").split(") ").at(-1)!.split(" ");

const argvOf = (pid: number): ReadonlyArray<string> =>
  NodeFS.readFileSync(`/proc/${pid}/cmdline`, "utf8").replace(/\0$/u, "").split("\0");

interface ProcessInfo {
  readonly parent: number;
  /** The effective one. */
  readonly uid: number;
  readonly name: string;
  readonly argv: ReadonlyArray<string>;
}

/** For macOS, which has no /proc. Arguments with spaces come apart. */
export function processFromPs(pid: number): ProcessInfo {
  const ps = (...columns: ReadonlyArray<string>) =>
    execFileSync("ps", [...columns.flatMap((column) => ["-o", `${column}=`]), "-p", String(pid)], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
      timeout: 2_000,
    }).trim();
  const [parent = "", uid = "", ...argv] = ps("ppid", "uid", "args").split(/\s+/u);
  return { parent: Number(parent), uid: Number(uid), name: NodePath.basename(ps("comm")), argv };
}

function processInfo(pid: number): ProcessInfo {
  if (process.platform === "darwin") return processFromPs(pid);
  return {
    parent: Number(statOf(pid)[1]),
    uid: Number(/^Uid:\s+\d+\s+(\d+)/mu.exec(NodeFS.readFileSync(`/proc/${pid}/status`, "utf8"))?.[1]),
    name: NodeFS.readFileSync(`/proc/${pid}/comm`, "utf8").trim(),
    argv: argvOf(pid),
  };
}

/** The command lines above a process, nearest first, up to our own daemon. */
export function processChain(pid: number, stopAt = process.pid): ReadonlyArray<string> {
  const chain: Array<string> = [];
  try {
    for (let at = pid; at > 1 && at !== stopAt && chain.length < 12; ) {
      const { parent, argv } = processInfo(at);
      at = parent;
      const command = argv.join(" ");
      if (command) chain.push(command.slice(0, 2_000));
    }
  } catch {
    // It ended, or belongs to someone else.
  }
  return chain;
}

export interface Asker {
  readonly name: string;
  readonly argv: ReadonlyArray<string>;
  readonly cwd: string | null;
  /** Only the real sudo runs as root before anyone gave a password. A program of the user cannot fake it. */
  readonly isSudo: boolean;
}

/** Who started askpass. */
export function askerOf(pid: number): Asker {
  const cwdOf = (at: number): string | null => {
    try {
      return NodeFS.readlinkSync(`/proc/${at}/cwd`);
    } catch {
      return null;
    }
  };
  try {
    const { name, argv, parent, uid } = processInfo(pid);
    return { name, argv, cwd: cwdOf(pid) ?? cwdOf(parent), isSudo: name === "sudo" && uid === 0 };
  } catch {
    return { name: "a program", argv: [], cwd: null, isSudo: false };
  }
}

/** Whether the answer to a prompt is no secret, so that the user should see what they type. */
export const isOpenQuestion = (prompt: string): boolean => /^username\b|\(yes\/no/iu.test(prompt.trim());

/**
 * Answers polkit's password prompt for the commands that process `pid` starts, and only for those.
 * Resolves when polkit knows about it. The password goes from here to polkit; `pid` never sees it.
 */
export function startPolkitAgent(
  pid: number,
  ask: (prompt: { readonly label: string; readonly message: string; readonly again: boolean }) => Promise<Buffer | null>,
  signal: AbortSignal,
): Promise<void> {
  if (NodeFS.statSync(`/proc/${pid}`).uid !== process.getuid?.()) throw new Error("That process is not yours.");
  const script = findProgram("script", "/", SYSTEM_PATH);
  const agent = findProgram("pkttyagent", "/", SYSTEM_PATH);
  if (!script || !agent) throw new Error("pkttyagent or script is not installed.");
  // The agent insists on a terminal, which `script` gives it. It closes fd 5 once polkit accepted it.
  const command =
    `${agent} --process ${pid},${statOf(pid)[19]} --notify-fd 5 5>&1 >/dev/tty 2>&1 </dev/tty | ` +
    `{ cat >/dev/null; echo eixo-ready >/dev/tty; }`;
  return new Promise((resolve, reject) => {
    const child = spawn(script, ["-qefc", command, "/dev/null"], {
      env: { PATH: SYSTEM_PATH, SHELL: "/bin/sh", LC_ALL: "C", TERM: "dumb" },
      stdio: ["pipe", "pipe", "ignore"],
    });
    let seen = "";
    let message = "";
    let ready = false;
    let asked = 0;
    // Ctrl+C makes the agent leave by itself, so polkit hears at once that nobody will answer.
    const stop = () => {
      child.stdin.end("\u0003");
      setTimeout(() => child.kill("SIGKILL"), 1_000).unref();
    };
    signal.addEventListener("abort", stop, { once: true });
    child.stdin.on("error", () => {});
    child.on("error", reject);
    child.on("close", () => {
      signal.removeEventListener("abort", stop);
      reject(new Error("polkit did not accept eixo as the one to ask."));
    });
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => {
      seen += chunk.replace(/\u001b\[[\d;]*m/gu, "").replaceAll("\r", "");
      if (!ready && seen.includes("eixo-ready\n")) {
        ready = true;
        seen = seen.replace("eixo-ready\n", "");
        resolve();
      }
      message = /^==== AUTHENTICATING FOR .* ====\n([^]*?)\n(?:Authenticating as|Multiple identities)/mu.exec(seen)?.[1] ?? message;
      const choice = /Choose identity to authenticate as \(1-\d+\): $/u.test(seen);
      const prompt = /(?:^|\n)([^\n]+: ?)$/u.exec(seen)?.[1];
      if (!prompt) return;
      if (choice) {
        const own = new RegExp(`^\\s*(\\d+)\\.\\s.*\\b${process.env.USER ?? "root"}\\b`, "mu").exec(seen)?.[1];
        seen = "";
        child.stdin.write(`${own ?? "1"}\n`);
        return;
      }
      seen = "";
      void ask({ label: prompt.replace(/: ?$/u, "").trim(), message, again: asked++ > 0 }).then((secret) => {
        if (!secret) return stop();
        child.stdin.write(Buffer.concat([secret, Buffer.from("\n")]), () => secret.fill(0));
      }, stop);
    });
  });
}

/** What the user's own dialog said: a secret, a no, or nothing we can use, so that we ask ourselves. */
export async function askSecretHook(
  hook: { readonly command: string; readonly timeoutMs: number },
  request: Record<string, unknown>,
  signal?: AbortSignal,
): Promise<Buffer | "declined" | null> {
  return new Promise((resolve) => {
    const child = spawn("/bin/sh", ["-c", hook.command], { detached: true, stdio: ["pipe", "pipe", "ignore"] });
    const chunks: Array<Buffer> = [];
    const stop = () => {
      try {
        process.kill(-child.pid!, "SIGTERM");
      } catch {}
    };
    const timer = setTimeout(stop, hook.timeoutMs);
    signal?.addEventListener("abort", stop, { once: true });
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify(request));
    child.stdout.on("data", (chunk: Buffer) => chunks.push(chunk));
    child.on("error", () => resolve(null));
    child.on("close", (code) => {
      clearTimeout(timer);
      signal?.removeEventListener("abort", stop);
      const output = Buffer.concat(chunks);
      for (const chunk of chunks) chunk.fill(0);
      const secret = output.at(-1) === 0x0a ? output.subarray(0, -1) : output;
      // Dialogs such as zenity and kdialog leave with 1 when the user cancels.
      if (code === 1) resolve("declined");
      else resolve(code === 0 && secret.length > 0 ? secret : null);
    });
  });
}

const helperDir = (runtimeDir: string) => NodePath.join(runtimeDir, "agent-tools");

/** What makes a harness's commands ask us for a password. Without a session, as for Cursor, we find it. */
export function secretEnvironment(runtimeDir: string, path: string, sessionId?: string): Record<string, string> {
  const askpass = NodePath.join(helperDir(runtimeDir), "askpass");
  return {
    PATH: `${NodePath.join(helperDir(runtimeDir), "bin")}:${path}`,
    SUDO_ASKPASS: askpass,
    SSH_ASKPASS: askpass,
    SSH_ASKPASS_REQUIRE: "force",
    GIT_ASKPASS: askpass,
    ...(sessionId ? { EIXO_SECRET_SESSION: sessionId } : {}),
  };
}

/** Deletes the secrets of `file` deliveries whose daemon was killed before it could. */
function removeLeftSecrets(runtimeDir: string): void {
  try {
    for (const name of NodeFS.readdirSync(runtimeDir)) {
      if (name.startsWith(SECRET_DIR_PREFIX)) NodeFS.rmSync(NodePath.join(runtimeDir, name), { recursive: true, force: true });
    }
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code !== "ENOENT") console.error("[eixo daemon] cannot delete left secrets:", err);
  }
}

/** The folder of stand-ins for `sudo` and `pkexec`, and the askpass program. */
export function installSecretHelpers(runtimeDir: string, socketPath: string): { readonly askpass: string } {
  removeLeftSecrets(runtimeDir);
  const quote = (word: string) => `'${word.replaceAll("'", `'\\''`)}'`;
  const helper = `exec ${[process.execPath, NodeURL.fileURLToPath(new URL("./secretHelper.ts", import.meta.url)), socketPath].map(quote).join(" ")}`;
  const bin = NodePath.join(helperDir(runtimeDir), "bin");
  const askpass = NodePath.join(helperDir(runtimeDir), "askpass");
  const files: Record<string, string> = {
    [askpass]: `#!/bin/sh\n${helper} askpass "$@"\n`,
    [NodePath.join(bin, "pkexec")]: `#!/bin/sh\n${helper} pkexec "$@"\n`,
    // With a terminal sudo would ask there, where nobody is. -A makes it ask us, unless told how to ask.
    [NodePath.join(bin, "sudo")]: `#!/bin/sh
for dir in ${SYSTEM_PATH.replaceAll(":", " ")}; do [ -x "$dir/sudo" ] && real="$dir/sudo" && break; done
[ -n "$real" ] || { echo "sudo: not installed" >&2; exit 127; }
for arg; do
  case "$arg" in
    --stdin|--askpass|--non-interactive) exec "$real" "$@" ;;
    --*) ;;
    -*[SAn]*) exec "$real" "$@" ;;
    -*) ;;
    *) break ;;
  esac
done
exec "$real" -A "$@"
`,
  };
  NodeFS.mkdirSync(bin, { recursive: true, mode: 0o700 });
  for (const [path, content] of Object.entries(files)) {
    const temporary = `${path}.${process.pid}.tmp`;
    NodeFS.writeFileSync(temporary, content, { mode: 0o700 });
    NodeFS.renameSync(temporary, path);
  }
  return { askpass };
}
