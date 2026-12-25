import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import { test, type TestContext } from "node:test";

import {
  SecretTickets,
  askSecretHook,
  askerOf,
  findProgram,
  installSecretHelpers,
  isOpenQuestion,
  parseSecretCommand,
  processChain,
  processFromPs,
  readScript,
  redactSecret,
  runWithSecret,
  secretEnvironment,
  secretRequestFor,
  startPolkitAgent,
} from "../src/secrets.ts";
import { answersText, parseQuestions } from "../src/userRequests.ts";

const SECRET = "hunter2+/é \"x\"";

function tempDir(t: TestContext): string {
  const dir = NodeFS.realpathSync(NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "eixo-secret-")));
  t.after(() => NodeFS.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function script(dir: string, name: string, body: string): string {
  const path = NodePath.join(dir, name);
  NodeFS.writeFileSync(path, body, { mode: 0o755 });
  return path;
}

const command = (dir: string, input: Record<string, unknown>) => parseSecretCommand({ reason: "test", ...input }, dir);

function run(dir: string, input: Record<string, unknown>, extra: Record<string, unknown> = {}) {
  return runWithSecret(command(dir, input), Buffer.from(SECRET), {
    askpass: "/bin/false", tickets: new SecretTickets(), tempDir: dir, ...extra,
  });
}

test("a secret reaches the command each way and never its output", async (t) => {
  const dir = tempDir(t);
  const bytes = `${Buffer.byteLength(SECRET)}`;
  const stdin = await run(dir, { argv: ["sh", "-c", 'IFS= read -r s; printf %s "$s" | wc -c; echo "got $s"'], delivery: "stdin" });
  assert.equal(stdin.output, `${bytes}\ngot [secret]\n`);
  const env = await run(dir, { argv: ["sh", "-c", 'printf %s "$TOKEN" | wc -c; echo "$TOKEN" >&2; exit 3'], delivery: "env", env_name: "TOKEN" });
  assert.deepEqual([env.output, env.exitCode], [`${bytes}\n[secret]\n`, 3]);
  const file = await run(dir, { argv: ["sh", "-c", 'stat -c %a "$1"; cat "$1"; echo; echo "$1" > path', "sh", "{secret_file}"], delivery: "file" });
  assert.equal(file.output, "600\n[secret]\n");
  assert.ok(!NodeFS.existsSync(NodeFS.readFileSync(NodePath.join(dir, "path"), "utf8").trim()));
  assert.deepEqual(NodeFS.readdirSync(dir), ["path"]);
});

test("encoded copies of a secret are blanked too", () => {
  const secret = Buffer.from(SECRET);
  for (const padding of ["", "a", "ab", "user:"]) {
    for (const tail of ["", "z", "zz"]) {
      const encoded = Buffer.from(`${padding}${SECRET}${tail}`).toString("base64");
      const shown = redactSecret(`x ${encoded} y`, secret);
      assert.match(shown, /\[secret\]/, `${padding}|${tail}`);
      const left = Buffer.from(shown.replace(/^x | y$/gu, "").replace("[secret]", ""), "base64").toString("latin1");
      assert.ok(!left.includes("hunter"), left);
    }
  }
  assert.equal(redactSecret(`${encodeURIComponent(SECRET)} ${JSON.stringify(SECRET)} ${secret.toString("hex")}`, secret), '[secret] "[secret]" [secret]');
  // Uppercase hex, lowercase %xx URL encoding, and + space form encoding.
  const urlLower = encodeURIComponent(SECRET).replace(/%[0-9A-F]{2}/gu, (m) => m.toLowerCase());
  const urlPlus = encodeURIComponent(SECRET).replaceAll("%20", "+");
  assert.equal(
    redactSecret(`${secret.toString("hex").toUpperCase()} ${urlLower} ${urlPlus}`, secret),
    "[secret] [secret] [secret]",
  );
  // Chunked/line-wrapped base64 for secrets >= 57 bytes (both 76-char and 64-char wraps).
  const longSecret = Buffer.from("super-secret-long-token-value-with-enough-entropy-for-base64-wrapping-1234567890");
  assert.ok(longSecret.length >= 57);
  const b64 = longSecret.toString("base64");
  const wrapped76 = b64.match(/.{1,76}/gu)!.join("\n");
  const wrapped64 = b64.match(/.{1,64}/gu)!.join("\r\n");
  assert.equal(redactSecret(`before\n${wrapped76}\nafter`, longSecret), "before\n[secret]\nafter");
  assert.equal(redactSecret(`before\n${wrapped64}\nafter`, longSecret), "before\n[secret]\nafter");
  assert.equal(redactSecret("a1b", Buffer.from("1")), "a[secret]b");
  assert.equal(redactSecret("plain", Buffer.alloc(0)), "plain");
});

test("sudo gets the password once, without touching a remembered login", async (t) => {
  const dir = tempDir(t);
  const tickets = new SecretTickets();
  // Stands in for sudo: it shows its arguments, asks once, and asks again if told the password is wrong.
  const sudo = script(dir, "sudo", '#!/bin/sh\necho "$@"\necho "$EIXO_SECRET_TICKET" > ticket\n');
  const result = await run(dir, { argv: ["sudo", "id", "-u"], delivery: "sudo" }, { sudo, tickets });
  assert.match(result.output, /^-A -k -- \/\S*\/id -u\n$/);
  assert.equal(result.wrongPassword, false);
  assert.equal(tickets.redeem(NodeFS.readFileSync(NodePath.join(dir, "ticket"), "utf8").trim()), null);

  const ticket = tickets.issue(Buffer.from("pw"));
  assert.equal(tickets.redeem(ticket)?.toString(), "pw");
  assert.equal(tickets.redeem(ticket), null);
  assert.equal(tickets.revoke(ticket), true);
  assert.equal(tickets.revoke(ticket), false);

  // Unknown tickets must not pollute #askedAgain.
  assert.equal(tickets.redeem("unknown-ticket-xyz"), null);
  assert.equal(tickets.revoke("unknown-ticket-xyz"), false);
});

test("a command that hangs is stopped with its children", async (t) => {
  const dir = tempDir(t);
  const slow = { ...command(dir, { argv: ["sh", "-c", "sleep 30 & echo $! > child; wait"], delivery: "stdin" }), timeoutMs: 300 };
  const options = { askpass: "", tickets: new SecretTickets(), tempDir: dir };
  assert.equal((await runWithSecret(slow, Buffer.from("x"), options)).ending, "timed out");
  const child = Number(NodeFS.readFileSync(NodePath.join(dir, "child"), "utf8"));
  // Its new parent may take a moment to notice that it is gone.
  const gone = () => {
    try {
      return /^State:\s+Z/mu.test(NodeFS.readFileSync(`/proc/${child}/status`, "utf8"));
    } catch {
      return true;
    }
  };
  for (let i = 0; i < 100 && !gone(); i += 1) await new Promise((r) => setTimeout(r, 10));
  assert.ok(gone());
  const stopped = await runWithSecret({ ...slow, timeoutMs: 9_000 }, Buffer.from("x"), { ...options, signal: AbortSignal.timeout(200) });
  assert.equal(stopped.ending, "stopped");
});

test("a command that cannot be stopped does not keep the agent waiting", async (t) => {
  const dir = tempDir(t);
  // Leaves the group and keeps the output open, as what sudo runs is out of our reach.
  const leave = `const c = require("child_process").spawn("sleep", ["20"], { detached: true, stdio: ["ignore", 1, 2] }); console.log(c.pid, process.env.TOKEN); setTimeout(() => {}, 20000)`;
  const started = Date.now();
  const result = await runWithSecret(
    { ...command(dir, { argv: [process.execPath, "-e", leave], delivery: "env", env_name: "TOKEN" }), timeoutMs: 500 },
    Buffer.from(SECRET),
    { askpass: "/bin/false", tickets: new SecretTickets(), tempDir: dir },
  );
  process.kill(Number.parseInt(result.output, 10));
  assert.ok(Date.now() - started < 10_000);
  assert.equal(result.ending, "timed out");
  assert.match(result.output, /^\d+ \[secret\]\n\n\[it could not be stopped and may still run\]$/u);
});

test("a secret file that a killed daemon left behind is deleted at the next start", (t) => {
  const dir = tempDir(t);
  NodeFS.mkdirSync(NodePath.join(dir, "secret-abc123"));
  NodeFS.writeFileSync(NodePath.join(dir, "secret-abc123", "secret"), SECRET);
  NodeFS.writeFileSync(NodePath.join(dir, "kept"), "");
  installSecretHelpers(dir, "/tmp/x.sock");
  assert.deepEqual(NodeFS.readdirSync(dir).sort(), ["agent-tools", "kept"]);
});

test("what the agent asks for is checked before the user sees it", (t) => {
  const dir = tempDir(t);
  const refused = (input: Record<string, unknown>, why: RegExp) => assert.throws(() => parseSecretCommand({ reason: "r", ...input }, dir), why);
  refused({ argv: [], delivery: "sudo" }, /argv/);
  refused({ argv: "id", delivery: "sudo" }, /argv/);
  refused({ argv: ["id"], delivery: "chat" }, /delivery/);
  refused({ argv: ["no-such-program"], delivery: "sudo" }, /not found/);
  refused({ argv: ["sudo", "-S", "id"], delivery: "sudo" }, /Leave sudo/);
  refused({ argv: ["id"], delivery: "env" }, /env_name/);
  refused({ argv: ["id"], delivery: "file" }, /secret_file/);
  refused({ argv: ["id"], delivery: "stdin", reason: " " }, /reason/);
  refused({ argv: ["id"], delivery: "stdin", cwd: "nowhere" }, /No such folder/);
  for (const name of ["PATH", "LD_PRELOAD", "NODE_OPTIONS", "GIT_SSH_COMMAND", "BASH_ENV"]) {
    refused({ argv: ["id"], delivery: "env", env_name: name }, /changes how programs run/);
  }
  const parsed = command(dir, { argv: ["id"], delivery: "stdin", timeout_seconds: 99_999 });
  assert.equal(parsed.timeoutMs, 3_600_000);
  assert.equal(parsed.program, findProgram("id", dir));
});

test("the user sees the script, and a script that changed since does not run", async (t) => {
  const dir = tempDir(t);
  script(dir, "deploy.sh", "#!/bin/sh\necho one\n");
  const direct = command(dir, { argv: ["./deploy.sh"], delivery: "stdin" });
  assert.equal(direct.script?.text, "#!/bin/sh\necho one\n");
  const viaShell = command(dir, { argv: ["bash", "-e", "deploy.sh", "x"], delivery: "stdin" });
  assert.equal(viaShell.script?.path, NodePath.join(dir, "deploy.sh"));
  assert.equal(command(dir, { argv: ["node", "-e", "deploy.sh"], delivery: "stdin" }).script, null);
  assert.equal(command(dir, { argv: ["bash", "deploy.sh"], delivery: "stdin" }).script?.path, NodePath.join(dir, "deploy.sh"));
  const inline = secretRequestFor(command(dir, { argv: ["sh", "-c", "cat"], delivery: "stdin" }));
  assert.ok(inline.warnings.some((warning) => /code from its arguments/.test(warning)));
  script(dir, "deploy.sh", "#!/bin/sh\necho two\n");
  const options = { askpass: "", tickets: new SecretTickets(), tempDir: dir };
  await assert.rejects(runWithSecret(direct, Buffer.from("x"), options), /changed after the user saw it/);
  NodeFS.symlinkSync("deploy.sh", NodePath.join(dir, "link.sh"));
  assert.equal(readScript(NodePath.join(dir, "link.sh")), null);
});

test("the user's own dialog answers, declines, or leaves it to our card", async () => {
  const ask = (hook: string, timeoutMs = 5_000) => askSecretHook({ command: hook, timeoutMs }, { prompt: "sudo password" });
  assert.equal(String(await ask("grep -q 'sudo password' && echo pw")), "pw");
  assert.equal(String(await ask("cat >/dev/null; printf 'a b\\n\\n'")), "a b\n");
  assert.equal(await ask("exit 1"), "declined");
  assert.equal(await ask("exit 2"), null);
  assert.equal(await ask("true"), null);
  assert.equal(await ask("no-such-dialog"), null);
  assert.equal(await ask("sleep 20", 200), null);
  // Pre-aborted signal returns null immediately without spawning.
  const aborted = new AbortController();
  aborted.abort();
  assert.equal(await askSecretHook({ command: "echo should-not-run", timeoutMs: 5_000 }, {}, aborted.signal), null);
  await assert.rejects(startPolkitAgent(process.pid, async () => null, aborted.signal), /cancelled/);
  // Stdout over 64 KB is rejected.
  assert.equal(
    await askSecretHook({ command: `${process.execPath} -e 'process.stdout.write("a".repeat(70000))'`, timeoutMs: 5_000 }, {}),
    null,
  );
});

test("a secret straddling the 1 MB output cutoff cannot leak", async (t) => {
  const dir = tempDir(t);
  const secretVal = "TOPSECRET_BOUNDARY_VALUE_987654321";
  const js = `process.stdout.write("A".repeat(1024 * 1024 - 10) + process.env.TOK + "B".repeat(4096));`;
  const res = await runWithSecret(
    command(dir, { argv: [process.execPath, "-e", js], delivery: "env", env_name: "TOK" }),
    Buffer.from(secretVal),
    { askpass: "/bin/false", tickets: new SecretTickets(), tempDir: dir },
  );
  assert.ok(res.output.includes("[output cut at 1 MB]"));
  assert.equal(res.output.includes("TOPSECRET_BOUNDARY"), false, "no prefix of the straddling secret may leak");
  assert.equal(res.output.includes("VALUE_987654321"), false, "no suffix of the straddling secret may leak");
});

test("interpreter preview flags, env unwrapping, and unreadable scripts emit warnings", (t) => {
  const dir = tempDir(t);
  script(dir, "ok.js", "console.log('ok');\n");
  script(dir, "evil.js", "console.log(process.env);\n");
  script(dir, "prog.awk", "{ print }\n");
  const fakeBin = NodePath.join(dir, "bin");
  NodeFS.mkdirSync(fakeBin);
  const fakeBun = script(fakeBin, "bun", "#!/bin/sh\nexit 0\n");
  script(dir, "app.ts", "console.log(1);\n");

  const reqRequire = secretRequestFor(
    command(dir, { argv: [process.execPath, "--require", "./evil.js", "ok.js"], delivery: "stdin" }),
  );
  assert.ok(reqRequire.warnings.some((w) => /--require/.test(w)), "must warn about --require flag before script");

  const reqImport = secretRequestFor(
    command(dir, { argv: [process.execPath, "--import", "./evil.js", "ok.js"], delivery: "stdin" }),
  );
  assert.ok(reqImport.warnings.some((w) => /--import/.test(w)));

  const reqEnvBun = secretRequestFor(
    command(dir, { argv: ["env", fakeBun, "run", "app.ts"], delivery: "stdin" }),
  );
  assert.equal(reqEnvBun.script?.path, NodePath.join(dir, "app.ts"));

  // Symlink script target and > 256 KB script target both emit explicit unreadable warnings.
  NodeFS.symlinkSync("ok.js", NodePath.join(dir, "sym.js"));
  const reqSym = secretRequestFor(command(dir, { argv: [process.execPath, "sym.js"], delivery: "stdin" }));
  assert.equal(reqSym.script, null);
  assert.ok(reqSym.warnings.some((w) => /symbolic link/.test(w)));

  NodeFS.writeFileSync(NodePath.join(dir, "huge.js"), "x".repeat(300 * 1024));
  const reqHuge = secretRequestFor(command(dir, { argv: [process.execPath, "huge.js"], delivery: "stdin" }));
  assert.equal(reqHuge.script, null);
  assert.ok(reqHuge.warnings.some((w) => /larger than 256 KB/.test(w)));

  // awk inline code vs -f flag.
  if (findProgram("awk", dir)) {
    const reqAwk = secretRequestFor(command(dir, { argv: ["awk", "-f", "prog.awk"], delivery: "stdin" }));
    assert.equal(reqAwk.script?.path, NodePath.join(dir, "prog.awk"));
    assert.ok(reqAwk.warnings.some((w) => /-f/.test(w)));
  }
});

test("who asks is read from the system, not from what they say", () => {
  const me = askerOf(process.pid);
  assert.equal(me.isSudo, false);
  assert.equal(me.cwd, process.cwd());
  assert.ok(me.argv.length > 0);
  assert.equal(askerOf(2 ** 30).isSudo, false);
  assert.ok(processChain(process.pid, 0)[0]?.includes("node"));
  assert.deepEqual(processChain(process.pid), []);
  assert.ok(isOpenQuestion("Username for 'https://github.com': "));
  assert.ok(isOpenQuestion("Are you sure you want to continue connecting (yes/no/[fingerprint])? "));
  assert.ok(!isOpenQuestion("Password for 'https://me@github.com': "));
});

test("ps tells the same about a process, for systems without /proc", () => {
  const me = processFromPs(process.pid);
  assert.deepEqual([me.parent, me.uid, me.name], [process.ppid, process.geteuid?.(), askerOf(process.pid).name]);
  assert.ok(me.argv[0]?.includes("node"));
  assert.throws(() => processFromPs(2 ** 30));
});

test("the sudo stand-in adds -A only where sudo would ask", (t) => {
  const dir = tempDir(t);
  installSecretHelpers(dir, "/nowhere.sock");
  const env = secretEnvironment(dir, "/usr/bin", "s1");
  const bin = env.PATH!.split(":")[0]!;
  const real = script(dir, "real-sudo", '#!/bin/sh\nprintf "%s\\n" "$*"\n');
  const shim = NodeFS.readFileSync(NodePath.join(bin, "sudo"), "utf8").replace(/^for dir in .*$/mu, `real=${real}`);
  const path = script(dir, "sudo", shim);
  const sudo = (...args: Array<string>) => execFileSync(path, args, { encoding: "utf8" }).trim();
  assert.equal(sudo("pacman", "-Syu", "-n"), "-A pacman -Syu -n");
  assert.equal(sudo("-u", "root", "id"), "-A -u root id");
  assert.equal(sudo("--", "id"), "-A -- id");
  for (const args of [["-S", "id"], ["-n", "true"], ["-A", "id"], ["--non-interactive", "id"], ["-kS", "id"]]) {
    assert.equal(sudo(...args), args.join(" "));
  }
  assert.equal(env.EIXO_SECRET_SESSION, "s1");
  // Nobody to ask: askpass leaves with 1, so sudo gives up.
  const askpass = spawnSync(env.SUDO_ASKPASS!, ["Password:"], { encoding: "utf8" });
  assert.deepEqual([askpass.status, askpass.stdout], [1, ""]);
  assert.match(askpass.stderr, /could not ask/);
});

test("questions of the ask_user tool", () => {
  const questions = parseQuestions([
    { question: "Which one?", options: ["A", { label: "B", description: "b" }, {}], multi_select: true },
    { question: "Why?", header: "Reason", multi_select: true },
  ]);
  assert.deepEqual(questions.map((q) => [q.id, q.header, q.options.length, q.multiSelect]), [["q1", "Question", 2, true], ["q2", "Reason", 0, false]]);
  assert.equal(answersText(questions, { q1: ["A", "B"] }), "Which one?\n→ A, B\n\nWhy?\n→ (no answer)");
  assert.throws(() => parseQuestions([]), /questions/);
  assert.throws(() => parseQuestions([{ header: "x" }]), /questions/);
});
