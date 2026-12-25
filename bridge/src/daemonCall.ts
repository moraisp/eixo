// One call to the daemon, for the small programs that harnesses and their commands start.
import * as NodeFS from "node:fs";
import * as NodeNet from "node:net";

/** `keepOpen` leaves the connection up, for what the daemon does only while the caller is there. */
export function callDaemon<T>(
  socketPath: string,
  method: string,
  params: Record<string, unknown>,
  options: { readonly keepOpen?: boolean } = {},
): Promise<T> {
  return new Promise((resolve, reject) => {
    let st: NodeFS.Stats;
    try {
      st = NodeFS.lstatSync(socketPath);
    } catch (err) {
      reject(err);
      return;
    }
    const uid = typeof process.getuid === "function" ? process.getuid() : undefined;
    if (st.isSymbolicLink() || !st.isSocket() || (uid !== undefined && st.uid !== uid)) {
      reject(new Error(`Refusing unsafe daemon socket ${socketPath}`));
      return;
    }
    const socket = NodeNet.connect(socketPath);
    let buffer = "";
    let done = false;
    const finish = (cb: () => void) => {
      if (done) return;
      done = true;
      cb();
    };
    socket.setEncoding("utf8");
    socket.on("connect", () => socket.write(`${JSON.stringify({ id: 1, method, params })}\n`));
    socket.on("data", (chunk) => {
      if (done) return;
      buffer += chunk;
      const lines = buffer.split("\n");
      buffer = lines.pop() ?? "";
      for (const rawLine of lines) {
        const line = rawLine.trim();
        if (!line) continue;
        let message: { id?: number; result?: T; error?: { message?: string } };
        try {
          message = JSON.parse(line) as { id?: number; result?: T; error?: { message?: string } };
        } catch (err) {
          finish(() => {
            socket.destroy();
            reject(new Error(`Invalid JSON from daemon: ${err instanceof Error ? err.message : String(err)}`));
          });
          return;
        }
        if (message.id !== 1) continue;
        const ok = message.result !== undefined && !message.error;
        finish(() => {
          if (options.keepOpen && ok) socket.unref();
          else socket.destroy();
          if (ok) resolve(message.result as T);
          else reject(new Error(message.error?.message ?? "no answer"));
        });
        return;
      }
    });
    socket.on("error", (err) => finish(() => reject(err)));
    socket.on("close", () => finish(() => reject(new Error("eixo closed the connection"))));
  });
}
