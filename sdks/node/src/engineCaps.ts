// What an engine binary can do, read from the binary itself (as the launcher's runtime/caps.rs):
// a folder copied in by hand or an older engine carries no manifest entry, but its code is there.
import { closeSync, lstatSync, openSync, readdirSync, readSync, statSync } from "node:fs";
import { basename, dirname, join } from "node:path";

/** The engine's --shardx-proxy-tls-floor: an engine with it checks a proxy's certificate against
 *  the ShardX proxy roots; an older one (158.0.8127.36 and before) checks it against the system
 *  roots and refuses ours (ERR_PROXY_CERTIFICATE_INVALID). Never change it. */
export const PROXY_TLS_MARKER = Buffer.from("shardx-proxy-tls-floor");

const seen = new Map<string, { stamp: string; found: boolean }>();

/** Whether an http:// proxy may go to the engine at `binary` as https://. Unknown (no engine,
 *  unreadable) counts as an older engine. */
export function checksProxyRoots(binary: string): boolean {
  return hasMarker(binary, PROXY_TLS_MARKER);
}

/** `marker` in every file the engine may run its code from. One read per engine version: the
 *  answer is kept against the size and mtime of every file that was read. */
export function hasMarker(binary: string, marker: Buffer): boolean {
  const files = codeFiles(binary);
  const stamp = JSON.stringify(files.map((f) => {
    try { const s = statSync(f); return [f, s.size, s.mtimeMs]; } catch { return [f]; }
  }));
  const key = `${binary}\0${marker.toString("hex")}`;
  const hit = seen.get(key);
  if (hit && hit.stamp === stamp) return hit.found;
  // Every copy the stub might load must have it: a stale one without it may be the one in use.
  const found = files.length > 0 && files.every((f) => fileContains(f, marker));
  seen.set(key, { stamp, found });
  return found;
}

/** Real subfolders only: a symlink such as the framework's Versions/Current is not followed. */
function subdirs(d: string): string[] {
  try {
    return readdirSync(d).map((n) => join(d, n)).filter((p) => {
      try { return lstatSync(p).isDirectory(); } catch { return false; }
    }).sort();
  } catch {
    return [];
  }
}

function isFile(p: string): boolean {
  try { return statSync(p).isFile(); } catch { return false; }
}

/** Every file the engine may run its code from: each version of the macOS framework named after
 *  the stub, each Windows chrome.dll beside chrome.exe or in a version folder, else the binary. */
export function codeFiles(binary: string): string[] {
  const dir = dirname(binary);
  if (basename(dir) === "MacOS") {
    const name = `${basename(binary)} Framework`;
    const fw = join(dirname(dir), "Frameworks", `${name}.framework`);
    let out = subdirs(join(fw, "Versions")).map((v) => join(v, name));
    if (!out.length) out = [join(fw, name)];
    out = out.filter(isFile);
    if (out.length) return out;
  }
  const out = [join(dir, "chrome.dll"), ...subdirs(dir).map((s) => join(s, "chrome.dll"))].filter(isFile);
  if (!out.length && isFile(binary)) out.push(binary);
  return out;
}

/** Streams the file, so a 300 MB engine never sits in memory at once. */
export function fileContains(path: string, needle: Buffer, chunk = 8 << 20): boolean {
  if (!needle.length) return true;
  let fd: number;
  try { fd = openSync(path, "r"); } catch { return false; }
  try {
    const keep = needle.length - 1;
    const size = Math.max(chunk, needle.length);
    const buf = Buffer.alloc(size + keep);
    let have = 0;
    for (;;) {
      const n = readSync(fd, buf, have, size, null);
      if (n === 0) return false;
      const end = have + n;
      if (buf.subarray(0, end).includes(needle)) return true;
      // The tail that could still start a match carries over to the next read.
      const k = Math.min(keep, end);
      buf.copyWithin(0, end - k, end);
      have = k;
    }
  } catch {
    return false;
  } finally {
    closeSync(fd);
  }
}
