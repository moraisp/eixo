import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

/**
 * Writes a file via temp file + rename so readers never see a partial write.
 * An existing symlink is followed, so dotfile-managed configs stay symlinks.
 * Without an explicit `mode`, an existing file keeps its mode and a new one is private.
 */
export function writeFileAtomic(file: string, data: string, mode?: number): void {
  let target = file;
  let currentMode: number | undefined;
  try {
    target = NodeFS.realpathSync(file);
    currentMode = NodeFS.statSync(target).mode & 0o777;
  } catch {
    // Follow dangling symlinks so dotfile-managed configs stay symlinks even before their target exists.
    let cur = file;
    for (let depth = 0; depth < 8; depth += 1) {
      let st: NodeFS.Stats;
      try {
        st = NodeFS.lstatSync(cur);
      } catch {
        break;
      }
      if (!st.isSymbolicLink()) break;
      const link = NodeFS.readlinkSync(cur);
      cur = NodePath.resolve(NodePath.dirname(cur), link);
    }
    target = cur;
  }
  const tmp = NodePath.join(
    NodePath.dirname(target),
    `.${NodePath.basename(target)}.${process.pid}.${NodeCrypto.randomBytes(6).toString("hex")}.tmp`,
  );
  const finalMode = mode ?? currentMode ?? 0o600;
  try {
    NodeFS.writeFileSync(tmp, data, { encoding: "utf8", mode: finalMode });
    NodeFS.chmodSync(tmp, finalMode); // `mode` above is masked by the umask
    NodeFS.renameSync(tmp, target);
  } catch (err) {
    try {
      NodeFS.rmSync(tmp, { force: true });
    } catch {}
    throw err;
  }
}

/**
 * Reads a JSON object that is about to be modified and written back. A missing file is `{}`, but a
 * file that exists and cannot be parsed throws: overwriting it would destroy the user's edits.
 */
export function readJsonObjectForUpdate<T extends object>(file: string): T {
  let raw: string;
  try {
    raw = NodeFS.readFileSync(file, "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === "ENOENT") return {} as T;
    throw err;
  }
  if (!raw.trim()) return {} as T;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    throw new Error(`${file} is not valid JSON; fix it before changing this setting (${(err as Error).message})`);
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`${file} must contain a JSON object; fix it before changing this setting`);
  }
  return parsed as T;
}

/** Reads JSON that is only looked at. Null when there is none. */
export function readJsonSafe<T>(filePath: string): T | null {
  try {
    return JSON.parse(NodeFS.readFileSync(filePath, "utf8")) as T;
  } catch {
    return null;
  }
}
