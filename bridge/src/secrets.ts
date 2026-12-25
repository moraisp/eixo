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
const MAX_SECRET_HOOK_BYTES = 64 * 1024;
/** Variables that change what runs, rather than give it a secret. */
const UNSAFE_ENV = /^(?:PATH|HOME|SHELL|IFS|ENV|BASH_ENV|PWD|LD_.*|DYLD_.*|NODE_OPTIONS|PYTHON(?:PATH|STARTUP|HOME)|PERL5?(?:LIB|OPT)|RUBY(?:LIB|OPT)|GIT_.*|SUDO_.*|SSH_.*|T3_.*|T3CODE_.*|EIXO_.*)$/u;
const INTERPRETER = /^(?:(?:ba|z|da|k|fi)?sh|python[\d.]*|node|perl|ruby|php|lua[\d.]*|bun|deno|tsx|uv|g?awk|mawk|pwsh|expect)$/u;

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

interface ScriptInspection {
  readonly script: ScriptPreview | null;
  readonly isInterpreter: boolean;
  readonly warnings: ReadonlyArray<string>;
}

function unreadableScriptWarning(displayPath: string, resolvedPath: string): string | null {
  const st = NodeFS.lstatSync(resolvedPath, { throwIfNoEntry: false });
  if (!st) return null;
  if (st.isSymbolicLink()) {
    return `Script ${displayPath} is a symbolic link and could not be previewed.`;
  }
  if (st.isFile() && st.size > MAX_SCRIPT_BYTES) {
    return `Script ${displayPath} is larger than 256 KB and could not be previewed.`;
  }
  return `Script ${displayPath} could not be previewed.`;
}

function unwrapEnv(program: string, argv: ReadonlyArray<string>, cwd: string): {
  readonly program: string;
  readonly argv: ReadonlyArray<string>;
  readonly warnings: ReadonlyArray<string>;
} {
  if (NodePath.basename(program) !== "env") return { program, argv, warnings: [] };
  const warnings: Array<string> = [];
  let i = 1;
  while (i < argv.length) {
    const arg = argv[i]!;
    if (arg === "--") {
      i += 1;
      break;
    }
    if (arg === "-S" || arg === "--split-string" || arg.startsWith("--split-string=")) {
      warnings.push("env -S splits arguments into flags or code that could not be previewed.");
      return { program, argv, warnings };
    }
    if (arg === "-u" || arg === "--unset" || arg === "-C" || arg === "--chdir") {
      i += 2;
      continue;
    }
    if (arg.startsWith("-")) {
      i += 1;
      continue;
    }
    if (/^[A-Za-z_][A-Za-z0-9_]*=/u.test(arg)) {
      i += 1;
      continue;
    }
    break;
  }
  const innerArgv = argv.slice(i);
  if (innerArgv.length === 0) return { program, argv, warnings };
  const resolved = findProgram(innerArgv[0]!, cwd) ?? innerArgv[0]!;
  return { program: resolved, argv: innerArgv, warnings };
}

/** The script behind a command and any preview bypass warnings. */
function inspectCommandScript(program: string, argv: ReadonlyArray<string>, cwd: string): ScriptInspection {
  const unwrapped = unwrapEnv(program, argv, cwd);
  const warnings: Array<string> = [...unwrapped.warnings];
  const name = NodePath.basename(unwrapped.program);
  if (INTERPRETER.test(name)) {
    const isShell = /sh$/u.test(name);
    const isPython = /^python/u.test(name);
    const isAwk = /^(?:g?awk|mawk)$/u.test(name);
    const isRunWrapper = /^(?:bun|deno|uv)$/u.test(name);
    const codeFlag = isShell || isPython || /^(?:pwsh|expect)$/u.test(name)
      ? /^(?:-[a-zA-Z]*c|-Command|--command)$/iu
      : /^(?:-[a-zA-Z]*[eEp]|--eval(?:=.*)?|--print(?:=.*)?)$/u;
    const takesValue = isShell
      ? /^(?:-[co])$/u
      : isPython
        ? /^(?:-[cmWX])$/u
        : /^(?:--(?:require|import|loader|experimental-loader|preload|conditions|eval|print|command|module|file|include|exec-path)|-[rmfIMWXOeEp])$/u;

    const flagsBeforeScript: Array<string> = [];
    let scriptArg: string | null = null;
    let inlineCode = false;
    let start = 1;
    if (isRunWrapper && unwrapped.argv[1] === "run") {
      start = 2;
    }
    for (let i = start; i < unwrapped.argv.length; i += 1) {
      const arg = unwrapped.argv[i]!;
      if (arg === "--") {
        scriptArg = unwrapped.argv[i + 1] ?? null;
        break;
      }
      if (arg.startsWith("-") && arg !== "-") {
        flagsBeforeScript.push(arg);
        if (codeFlag.test(arg)) {
          inlineCode = true;
        }
        if ((isAwk || name === "expect") && (arg === "-f" || arg === "--file")) {
          scriptArg = unwrapped.argv[i + 1] ?? null;
          i += 1;
          continue;
        }
        if ((isAwk || name === "expect") && arg.startsWith("-f") && arg.length > 2) {
          scriptArg = arg.slice(2);
          continue;
        }
        if (takesValue.test(arg)) {
          i += 1;
        }
        continue;
      }
      if (isAwk) {
        // Without -f, awk's first positional arg is inline code, not a script file.
        inlineCode = !scriptArg;
        break;
      }
      scriptArg = arg;
      break;
    }
    if (flagsBeforeScript.length > 0) {
      warnings.push(
        `Interpreter flags (${flagsBeforeScript.join(" ")}) run before the script and may execute extra code. Read all arguments carefully.`,
      );
    }
    if (!inlineCode && scriptArg) {
      const resolvedScript = NodePath.resolve(cwd, scriptArg);
      const preview = readScript(resolvedScript);
      if (preview) {
        return { script: preview, isInterpreter: true, warnings };
      }
      const unreadable = unreadableScriptWarning(scriptArg, resolvedScript);
      if (unreadable) warnings.push(unreadable);
    }
    return { script: null, isInterpreter: true, warnings };
  }
  const script = readScript(unwrapped.program);
  if (script?.text.startsWith("#!")) {
    return { script, isInterpreter: false, warnings };
  }
  if (!script && unwrapped.argv[0]?.includes("/")) {
    const st = NodeFS.lstatSync(unwrapped.program, { throwIfNoEntry: false });
    if (st?.isSymbolicLink()) {
      warnings.push(`Script ${unwrapped.argv[0]} is a symbolic link and could not be previewed.`);
    } else if (st?.isFile() && st.size > MAX_SCRIPT_BYTES) {
      try {
        const fd = NodeFS.openSync(unwrapped.program, NodeFS.constants.O_RDONLY | NodeFS.constants.O_NOFOLLOW);
        try {
          const head = Buffer.allocUnsafe(2);
          if (NodeFS.readSync(fd, head, 0, 2, 0) === 2 && head.toString("ascii") === "#!") {
            warnings.push(`Script ${unwrapped.argv[0]} is larger than 256 KB and could not be previewed.`);
          }
        } finally {
          NodeFS.closeSync(fd);
        }
      } catch {}
    }
  }
  return { script: null, isInterpreter: false, warnings };
}

/** The script behind a command: its program, or the first file it hands to an interpreter. */
function scriptOf(program: string, argv: ReadonlyArray<string>, cwd: string): ScriptPreview | null {
  return inspectCommandScript(program, argv, cwd).script;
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
  const inspected = inspectCommandScript(command.program, command.argv, command.cwd);
  for (const w of inspected.warnings) warnings.push(w);
  if (inspected.isInterpreter && !command.script) {
    warnings.push("Runs code from its arguments. Read them to the end.");
  }
  if (command.script?.truncated) warnings.push("The script is longer than what is shown.");
  return warnings;
}

/** Replaces `needle` inside `text` even when line breaks (`\n` / `\r\n`) wrap it across lines. */
function replaceWrapped(text: string, needle: string, replacement: string): string {
  if (!text.includes("\n") || needle.length < 40) return text;
  const probeA = needle.slice(0, 16);
  const probeB = needle.slice(16, 32);
  if (!text.includes(probeA) && !text.includes(probeB)) return text;
  const map: Array<number> = [];
  let stripped = "";
  for (let i = 0; i < text.length; i += 1) {
    const ch = text.charCodeAt(i);
    if (ch === 0x0a || ch === 0x0d) continue;
    map.push(i);
    stripped += text[i]!;
  }
  let out = "";
  let origCursor = 0;
  let searchFrom = 0;
  for (;;) {
    const idx = stripped.indexOf(needle, searchFrom);
    if (idx === -1) break;
    const origStart = map[idx]!;
    const origEnd = map[idx + needle.length - 1]! + 1;
    out += text.slice(origCursor, origStart) + replacement;
    origCursor = origEnd;
    searchFrom = idx + needle.length;
  }
  return origCursor === 0 ? text : out + text.slice(origCursor);
}

/** Blanks a secret out of `output`, also where it was encoded on the way. */
export function redactSecret(output: string, secret: Buffer): string {
  const plain = secret.toString("utf8");
  if (plain === "") return output;
  const forms = new Set([plain]);
  const wrappedForms = new Set<string>();
  if (plain.length >= 4) {
    const urlUpper = encodeURIComponent(plain);
    const urlLower = urlUpper.replace(/%[0-9A-F]{2}/gu, (m) => m.toLowerCase());
    forms.add(urlUpper);
    forms.add(urlLower);
    forms.add(urlUpper.replaceAll("%20", "+"));
    forms.add(urlLower.replaceAll("%20", "+"));
    forms.add(JSON.stringify(plain).slice(1, -1));
    const hex = secret.toString("hex");
    forms.add(hex);
    forms.add(hex.toUpperCase());
    const fullB64 = secret.toString("base64");
    const fullB64NoPad = fullB64.replace(/=+$/u, "");
    for (const candidate of [fullB64, fullB64NoPad]) {
      const urlSafe = candidate.replaceAll("+", "-").replaceAll("/", "_");
      forms.add(candidate);
      forms.add(urlSafe);
      if (secret.length >= 57) {
        wrappedForms.add(candidate);
        wrappedForms.add(urlSafe);
      }
    }
    // Inside a longer text, base64 depends on where the secret starts. Its middle part does not vary.
    for (const offset of [0, 1, 2]) {
      const encoded = Buffer.concat([Buffer.alloc(offset), secret]).toString("base64").replace(/=+$/u, "");
      const steady = encoded.slice(offset === 0 ? 0 : offset + 1, (offset + secret.length) % 3 === 0 ? undefined : -1);
      if (steady.length >= 4) {
        const urlSafe = steady.replaceAll("+", "-").replaceAll("/", "_");
        forms.add(steady);
        forms.add(urlSafe);
        if (secret.length >= 57) {
          wrappedForms.add(steady);
          wrappedForms.add(urlSafe);
        }
      }
    }
  }
  let redacted = [...forms]
    .sort((a, b) => b.length - a.length)
    .reduce((text, form) => text.replaceAll(form, "[secret]"), output);
  if (wrappedForms.size > 0 && redacted.includes("\n")) {
    for (const form of [...wrappedForms].sort((a, b) => b.length - a.length)) {
      redacted = replaceWrapped(redacted, form, "[secret]");
    }
  }
  return redacted;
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
  readonly #tickets = new Map<string, { secret: Buffer | null }>();
  readonly #askedAgain = new Set<string>();

  issue(secret: Buffer): string {
    const ticket = NodeCrypto.randomBytes(24).toString("hex");
    this.#tickets.set(ticket, { secret });
    return ticket;
  }

  /** Each ticket works once, so sudo cannot try a wrong password again and again. */
  redeem(ticket: string): Buffer | null {
    const entry = this.#tickets.get(ticket);
    if (!entry) return null;
    if (entry.secret === null) {
      this.#askedAgain.add(ticket);
      return null;
    }
    const secret = entry.secret;
    entry.secret = null;
    return secret;
  }

  /** Ends a ticket. True if sudo came back for another try, so the password was wrong. */
  revoke(ticket: string): boolean {
    this.#tickets.delete(ticket);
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
  if (signal?.aborted) {
    return Promise.resolve({ output: "", exitCode: null, ending: "stopped" });
  }
  return new Promise((resolve, reject) => {
    // Without a terminal no program can ask past us, and its own group lets us stop its children.
    const child = spawn(file, args, { cwd: command.cwd, env, detached: true, stdio: ["pipe", "pipe", "pipe"] });
    const chunks: Array<Buffer> = [];
    // Keep a bounded overlap past MAX_OUTPUT_BYTES so a secret straddling the 1 MB cut is redacted before trimming.
    const overlap = Math.min(256 * 1024, Math.max(secret.length * 6 + 64, 256));
    const maxKept = MAX_OUTPUT_BYTES + overlap;
    let size = 0;
    let keptBytes = 0;
    let dropped = false;
    let ending: SecretRunResult["ending"] = "exited";
    let settled = false;
    let stopped = false;
    let killTimer: ReturnType<typeof setTimeout> | null = null;
    let giveUpTimer: ReturnType<typeof setTimeout> | null = null;
    let stdinPayload: Buffer | null = null;
    const wipeStdin = () => {
      if (!stdinPayload) return;
      stdinPayload.fill(0);
      stdinPayload = null;
    };
    const collect = (chunk: Buffer) => {
      size += chunk.length;
      if (size > MAX_OUTPUT_BYTES) dropped = true;
      if (keptBytes >= maxKept) return;
      const room = maxKept - keptBytes;
      const slice = chunk.length > room ? chunk.subarray(0, room) : chunk;
      chunks.push(slice);
      keptBytes += slice.length;
    };
    const stop = (why: SecretRunResult["ending"]) => {
      if (settled || stopped) return;
      stopped = true;
      ending = why;
      const kill = (name: NodeJS.Signals) => {
        if (settled || !child.pid) return;
        try {
          process.kill(-child.pid, name);
        } catch {}
      };
      kill("SIGTERM");
      killTimer = setTimeout(() => {
        killTimer = null;
        if (settled) return;
        kill("SIGKILL");
        giveUpTimer = setTimeout(() => {
          giveUpTimer = null;
          giveUp();
        }, 1_000);
        giveUpTimer.unref();
      }, 3_000);
      killTimer.unref();
    };
    const timer = setTimeout(() => stop("timed out"), command.timeoutMs);
    const onAbort = () => stop("stopped");
    signal?.addEventListener("abort", onAbort, { once: true });
    if (signal?.aborted) onAbort();
    child.stdout.on("data", collect);
    child.stderr.on("data", collect);
    child.stdin.on("error", wipeStdin);
    child.stdin.on("close", wipeStdin);
    if (command.delivery === "stdin") {
      stdinPayload = Buffer.concat([secret, Buffer.from("\n")]);
      child.stdin.end(stdinPayload, wipeStdin);
    } else {
      child.stdin.end();
    }
    const settle = (done: () => void) => {
      // The caller wipes the secret afterwards, so a later end could not be redacted any more.
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (killTimer) clearTimeout(killTimer);
      if (giveUpTimer) clearTimeout(giveUpTimer);
      killTimer = null;
      giveUpTimer = null;
      wipeStdin();
      signal?.removeEventListener("abort", onAbort);
      done();
    };
    const finish = (exitCode: number | null, note = "") =>
      settle(() => {
        let output = redactSecret(Buffer.concat(chunks).toString("utf8"), secret);
        if (dropped) {
          output = output.slice(0, Math.max(0, output.length - overlap));
        }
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
  if (signal.aborted) return Promise.reject(new Error("polkit authentication was cancelled."));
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
    let closed = false;
    let killTimer: ReturnType<typeof setTimeout> | null = null;
    // Ctrl+C makes the agent leave by itself, so polkit hears at once that nobody will answer.
    const stop = () => {
      if (closed) return;
      child.stdin.end("\u0003");
      if (!killTimer) {
        killTimer = setTimeout(() => {
          killTimer = null;
          if (!closed) child.kill("SIGKILL");
        }, 1_000);
        killTimer.unref();
      }
    };
    signal.addEventListener("abort", stop, { once: true });
    child.stdin.on("error", () => {});
    child.on("error", (err) => {
      closed = true;
      if (killTimer) clearTimeout(killTimer);
      signal.removeEventListener("abort", stop);
      reject(err);
    });
    child.on("close", () => {
      closed = true;
      if (killTimer) clearTimeout(killTimer);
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
        const payload = Buffer.concat([secret, Buffer.from("\n")]);
        let wiped = false;
        const wipe = () => {
          if (wiped) return;
          wiped = true;
          payload.fill(0);
          secret.fill(0);
        };
        if (closed || child.stdin.destroyed || !child.stdin.writable) {
          wipe();
          return stop();
        }
        child.stdin.once("error", wipe);
        child.stdin.once("close", wipe);
        try {
          child.stdin.write(payload, wipe);
        } catch {
          wipe();
          stop();
        }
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
  if (signal?.aborted) return null;
  return new Promise((resolve) => {
    const child = spawn("/bin/sh", ["-c", hook.command], { detached: true, stdio: ["pipe", "pipe", "ignore"] });
    const chunks: Array<Buffer> = [];
    let totalBytes = 0;
    let overflow = false;
    let done = false;
    let killTimer: ReturnType<typeof setTimeout> | null = null;
    const stop = () => {
      if (done || !child.pid) return;
      try {
        process.kill(-child.pid, "SIGTERM");
      } catch {}
      if (!killTimer) {
        killTimer = setTimeout(() => {
          killTimer = null;
          if (done || !child.pid) return;
          try {
            process.kill(-child.pid, "SIGKILL");
          } catch {}
        }, 1_000);
        killTimer.unref();
      }
    };
    const timer = setTimeout(stop, hook.timeoutMs);
    timer.unref();
    const finish = (result: Buffer | "declined" | null) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      if (killTimer) clearTimeout(killTimer);
      killTimer = null;
      signal?.removeEventListener("abort", stop);
      for (const chunk of chunks) chunk.fill(0);
      chunks.length = 0;
      resolve(result);
    };
    signal?.addEventListener("abort", stop, { once: true });
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify(request));
    child.stdout.on("data", (chunk: Buffer) => {
      totalBytes += chunk.length;
      if (totalBytes > MAX_SECRET_HOOK_BYTES) {
        overflow = true;
        chunk.fill(0);
        stop();
        return;
      }
      chunks.push(chunk);
    });
    child.on("error", () => finish(null));
    child.on("close", (code) => {
      const output = Buffer.concat(chunks);
      for (const chunk of chunks) chunk.fill(0);
      chunks.length = 0;
      const slice = output.at(-1) === 0x0a ? output.subarray(0, -1) : output;
      let result: Buffer | "declined" | null;
      // Dialogs such as zenity and kdialog leave with 1 when the user cancels.
      if (overflow) result = null;
      else if (code === 1) result = "declined";
      else result = code === 0 && slice.length > 0 ? Buffer.from(slice) : null;
      output.fill(0);
      finish(result);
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
