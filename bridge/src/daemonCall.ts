// One call to the daemon, for the small programs that harnesses and their commands start.
import * as NodeNet from "node:net";

/** `keepOpen` leaves the connection up, for what the daemon does only while the caller is there. */
export function callDaemon<T>(
  socketPath: string,
  method: string,
  params: Record<string, unknown>,
  options: { readonly keepOpen?: boolean } = {},
): Promise<T> {
  return new Promise((resolve, reject) => {
    const socket = NodeNet.connect(socketPath);
    let buffer = "";
    let done = false;
    socket.setEncoding("utf8");
    socket.on("connect", () => socket.write(`${JSON.stringify({ id: 1, method, params })}\n`));
    socket.on("data", (chunk) => {
      if (done) return;
      buffer += chunk;
      const lines = buffer.split("\n");
      buffer = lines.pop() ?? "";
      for (const line of lines) {
        const message = JSON.parse(line) as { id?: number; result?: T; error?: { message?: string } };
        if (message.id !== 1) continue;
        done = true;
        if (options.keepOpen && message.result) socket.unref();
        else socket.destroy();
        if (message.result) resolve(message.result);
        else reject(new Error(message.error?.message ?? "no answer"));
        return;
      }
    });
    socket.on("error", reject);
    socket.on("close", () => reject(new Error("eixo closed the connection")));
  });
}
