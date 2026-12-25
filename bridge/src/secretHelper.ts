// What the stand-ins for askpass and pkexec run (see installSecretHelpers in secrets.ts).
import { spawn } from "node:child_process";

import { callDaemon } from "./daemonCall.ts";
import { SYSTEM_PATH, findProgram } from "./secrets.ts";

const [socketPath = "", role = "", ...args] = process.argv.slice(2);
const session = process.env.EIXO_SECRET_SESSION;

/** sudo, ssh or git wants a secret on our stdout. Leaving with 1 tells it that there is none. */
async function askpass(): Promise<void> {
  try {
    const answer = await callDaemon<{ secret?: string }>(socketPath, "secret.askpass", {
      session,
      ticket: process.env.EIXO_SECRET_TICKET,
      pid: process.ppid,
      prompt: args.join(" "),
    });
    if (answer.secret === undefined) process.exitCode = 1;
    else process.stdout.write(`${answer.secret}\n`);
  } catch (err) {
    const blocked = (err as NodeJS.ErrnoException | null)?.code === "EPERM";
    console.error(
      `eixo could not ask for the password: ${err instanceof Error ? err.message : String(err)}` +
        (blocked ? "\nYour sandbox blocks this. Use the run_with_secret tool, or run the command outside the sandbox." : ""),
    );
    process.exitCode = 1;
  }
}

/** Runs the real pkexec, with the daemon as the one that asks for the password. We never see it. */
async function pkexec(): Promise<void> {
  let ours = false;
  if (args.length > 0 && !["--version", "--help"].includes(args[0]!)) {
    try {
      await callDaemon(socketPath, "secret.pkexec", { session, pid: process.pid, argv: args }, { keepOpen: true });
      ours = true;
    } catch {
      // Then the desktop's own dialog asks, as without us.
    }
  }
  const real = findProgram("pkexec", "/", SYSTEM_PATH) ?? "/usr/bin/pkexec";
  const child = spawn(real, [...(ours ? ["--disable-internal-agent"] : []), ...args], { stdio: "inherit" });
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) process.on(signal, () => child.kill(signal));
  child.on("error", (err) => {
    console.error(`pkexec: ${err.message}`);
    process.exit(127);
  });
  child.on("close", (code, signal) => process.exit(code ?? (signal ? 128 : 1)));
}

if (role === "askpass") await askpass();
else if (role === "pkexec") await pkexec();
