// UDP through an HTTP proxy: bound UDP (draft-ietf-masque-connect-udp-listen-16), as the engine
// does it. One tunnel for any number of targets: `GET /.well-known/masque/udp/%2A/%2A/` with
// `Connect-UDP-Bind: ?1`, answered 101 with the same header and `Proxy-Public-Address`. A
// COMPRESSION_ASSIGN registers a STUN server per context (2 for IPv4, 4 for IPv6), the proxy
// answers ACK or CLOSE, and the datagrams of a context carry only the payload. The capsules go
// right behind the request: nothing waits for the 101 or the ACK. A proxy that answers 400, or 101
// without Connect-UDP-Bind, does not bind (TunnelMate before bind, or someone else's): no UDP.
// Plain CONNECT-UDP (one target per request) is no longer served.
import { createConnection, isIPv6 } from "node:net";
import { randomBytes } from "node:crypto";
import type { Duplex } from "node:stream";
import { udpReach, type ParsedProxy, type UdpReach } from "./proxy.js";

const MAX_HEAD = 16 * 1024;
const STUN_MAGIC = Buffer.from([0x21, 0x12, 0xa4, 0x42]);
export const BIND_PATH = "/.well-known/masque/udp/%2A/%2A/";
export const CAPSULE_DATAGRAM = 0x00;
export const COMPRESSION_ASSIGN = 0x11;
export const COMPRESSION_ACK = 0x12;
export const COMPRESSION_CLOSE = 0x13;
// Client contexts are even and start at 2.
const CTX_V4 = 2;
const CTX_V6 = 4;

export function bareHost(host: string): string {
  return host.replace(/^\[+/, "").replace(/\]+$/, "");
}

export function bindRequest(p: ParsedProxy): string {
  const bare = bareHost(p.host);
  const authority = bare.includes(":") ? `[${bare}]:${p.port}` : `${bare}:${p.port}`;
  let req = `GET ${BIND_PATH} HTTP/1.1\r\nHost: ${authority}\r\n`
    + "Connection: Upgrade\r\nUpgrade: connect-udp\r\nCapsule-Protocol: ?1\r\nConnect-UDP-Bind: ?1\r\n";
  if (p.username || p.password) {
    const token = Buffer.from(`${p.username ?? ""}:${p.password ?? ""}`).toString("base64");
    req += `Proxy-Authorization: Basic ${token}\r\n`;
  }
  return req + "\r\n";
}

export function putVarint(v: number): Buffer {
  if (v < 1 << 6) return Buffer.from([v]);
  if (v < 1 << 14) { const b = Buffer.alloc(2); b.writeUInt16BE(0x4000 | v); return b; }
  if (v < 2 ** 30) { const b = Buffer.alloc(4); b.writeUInt32BE((0x80000000 | v) >>> 0); return b; }
  const b = Buffer.alloc(8);
  b.writeBigUInt64BE(0xc000000000000000n | BigInt(v));
  return b;
}

/** [value, length] at `at`; null when `buf` holds only part of it. */
export function getVarint(buf: Buffer, at: number): [number, number] | null {
  if (at >= buf.length) return null;
  const len = 1 << (buf[at] >> 6);
  if (buf.length < at + len) return null;
  let v = buf[at] & 0x3f;
  for (let i = 1; i < len; i++) v = v * 256 + buf[at + i];
  return [v, len];
}

export function capsule(kind: number, body: Buffer): Buffer {
  return Buffer.concat([putVarint(kind), putVarint(body.length), body]);
}

/** 16 bytes of an IPv6 literal (no zone, no embedded IPv4). */
export function ipv6Bytes(ip: string): Buffer {
  const [head, tail = ""] = ip.split("::");
  const h = head ? head.split(":") : [];
  const t = ip.includes("::") && tail ? tail.split(":") : [];
  const groups = [...h, ...Array<string>(8 - h.length - t.length).fill("0"), ...t];
  const out = Buffer.alloc(16);
  groups.forEach((g, i) => out.writeUInt16BE(parseInt(g, 16), i * 2));
  return out;
}

/** COMPRESSION_ASSIGN of a compressed context: IP version, address, port. */
export function assignCapsule(ctx: number, ip: string, port: number): Buffer {
  const bare = bareHost(ip);
  const v6 = isIPv6(bare);
  const addr = v6 ? ipv6Bytes(bare) : Buffer.from(bare.split(".").map(Number));
  const portBuf = Buffer.alloc(2);
  portBuf.writeUInt16BE(port);
  return capsule(COMPRESSION_ASSIGN, Buffer.concat([putVarint(ctx), Buffer.from([v6 ? 6 : 4]), addr, portBuf]));
}

export function datagramCapsule(ctx: number, payload: Buffer): Buffer {
  return capsule(CAPSULE_DATAGRAM, Buffer.concat([putVarint(ctx), payload]));
}

export interface Capsule {
  kind: number;
  /** Context ID; -1 for a type unknown here. */
  ctx: number;
  /** The body after the context ID. */
  body: Buffer;
}

/** The complete capsules at the front of `buf`, and what is left. */
export function takeCapsules(buf: Buffer): { capsules: Capsule[]; rest: Buffer } {
  const capsules: Capsule[] = [];
  let used = 0;
  for (;;) {
    const kind = getVarint(buf, used);
    if (!kind) break;
    const size = getVarint(buf, used + kind[1]);
    if (!size) break;
    const at = used + kind[1] + size[1];
    if (buf.length < at + size[0]) break;
    const body = Buffer.from(buf.subarray(at, at + size[0]));
    const known = [CAPSULE_DATAGRAM, COMPRESSION_ASSIGN, COMPRESSION_ACK, COMPRESSION_CLOSE].includes(kind[0]);
    const ctx = known ? getVarint(body, 0) : null;
    capsules.push(ctx ? { kind: kind[0], ctx: ctx[0], body: body.subarray(ctx[1]) } : { kind: kind[0], ctx: -1, body });
    used = at + size[0];
  }
  return { capsules, rest: buf.subarray(used) };
}

export interface BindAnswer {
  status: number;
  /** By lower-case name. */
  headers: Map<string, string[]>;
  rest: Buffer;
}

/** The answer to the bind request so far: null until the head is complete. */
export function bindAnswer(buf: Buffer): BindAnswer | null {
  const end = buf.indexOf("\r\n\r\n");
  if (end < 0) {
    if (buf.length > MAX_HEAD) throw new Error("the proxy answered the bind request with an oversized head");
    return null;
  }
  const lines = buf.subarray(0, end).toString("latin1").split("\r\n");
  const m = /^HTTP\/\S+\s+(\d+)(?:\s|$)/.exec(lines[0]);
  if (!m) throw new Error("the proxy's answer to the bind request is not HTTP");
  const headers = new Map<string, string[]>();
  for (const line of lines.slice(1)) {
    const i = line.indexOf(":");
    if (i < 0) continue;
    const name = line.slice(0, i).trim().toLowerCase();
    headers.set(name, [...(headers.get(name) ?? []), line.slice(i + 1).trim()]);
  }
  return { status: Number(m[1]), headers, rest: buf.subarray(end + 4) };
}

/** A Boolean structured field set to true: one field line, `?1` (parameters ignored). */
function sfTrue(values: string[] | undefined): boolean {
  return values?.length === 1 && values[0].split(";")[0].trim() === "?1";
}

/** Checks a complete answer: the Proxy-Public-Address of an open tunnel (or null), else throws. */
export function bindOpened(a: Pick<BindAnswer, "status" | "headers">): string | null {
  if (a.status === 101) {
    if (!sfTrue(a.headers.get("connect-udp-bind"))) {
      throw new Error("the proxy does not bind UDP: it answered 101 without Connect-UDP-Bind");
    }
    const pub = a.headers.get("proxy-public-address")?.[0];
    return pub ? pub.replace(/^"|"$/g, "") : null;
  }
  if (a.status === 407) throw new Error("the proxy did not accept the login for UDP (HTTP 407)");
  if (a.status === 400) throw new Error("the proxy does not bind UDP (HTTP 400): TunnelMate before bind, or another proxy");
  throw new Error(`the proxy does not relay UDP: the bind request answered HTTP ${a.status}`);
}

function stunRequest(txn: Buffer): Buffer {
  return Buffer.concat([Buffer.from([0x00, 0x01, 0x00, 0x00]), STUN_MAGIC, txn]);
}

function isStunSuccess(d: Buffer, txn: Buffer): boolean {
  return d.length >= 20 && d[0] === 0x01 && d[1] === 0x01
    && d.subarray(4, 8).equals(STUN_MAGIC) && d.subarray(8, 20).equals(txn);
}

/** The STUN server to ask per family: [IPv6?, address, port]. */
export type BindAsk = readonly [boolean, string, number];

/**
 * A bind tunnel on `stream` (a plain or TLS socket, already connected): one STUN Binding per
 * family in a context of its own. Resolves with the HTTP status of the answer (null without one)
 * and what came back; never rejects. The stream is left open for the caller to close.
 */
export function bindProbeOn(
  stream: Duplex, p: ParsedProxy, asks: readonly BindAsk[], timeoutMs: number, started: number,
): Promise<{ status: number | null; reach: UdpReach }> {
  return new Promise((resolve) => {
    const ctxs = new Map<number, { v6: boolean; txn: Buffer; capsule: Buffer; ip: string; port: number }>();
    const out: Buffer[] = [Buffer.from(bindRequest(p))];
    for (const [v6, ip, port] of asks) {
      const ctx = v6 ? CTX_V6 : CTX_V4;
      const txn = randomBytes(12);
      const dg = datagramCapsule(ctx, stunRequest(txn));
      ctxs.set(ctx, { v6, txn, capsule: dg, ip, port });
      out.push(assignCapsule(ctx, ip, port), dg);
    }
    let status: number | null = null;
    let publicAddress: string | null = null;
    let head: Buffer | null = Buffer.alloc(0); // null once the tunnel is open
    let inbox: Buffer = Buffer.alloc(0);
    const got = new Map<boolean, number>();
    const refused = new Map<boolean, string>();
    let settled = false;
    let stepTimer: NodeJS.Timeout | undefined;
    let resendTimer: NodeJS.Timeout | undefined;
    const pending = () => [...ctxs].filter(([, c]) => !got.has(c.v6) && !refused.has(c.v6));
    const finish = (error?: string) => {
      if (settled) return;
      settled = true;
      clearTimeout(stepTimer);
      clearTimeout(resendTimer);
      stream.off("data", onData);
      stream.off("error", onError);
      stream.off("close", onClose);
      const why = got.size ? undefined
        : error ?? refused.get(false) ?? refused.get(true) ?? "no UDP came back through the proxy's bind tunnel";
      const reach = udpReach(got.get(false) ?? null, got.get(true) ?? null, why);
      if (publicAddress) reach.publicAddress = publicAddress;
      resolve({ status, reach });
    };
    const check = () => {
      const { capsules, rest } = takeCapsules(inbox);
      inbox = rest;
      for (const c of capsules) {
        const mine = ctxs.get(c.ctx);
        if (!mine || got.has(mine.v6)) continue;
        if (c.kind === COMPRESSION_CLOSE) {
          refused.set(mine.v6, `the proxy refused UDP to ${mine.ip}:${mine.port} (COMPRESSION_CLOSE)`);
        } else if (c.kind === CAPSULE_DATAGRAM && isStunSuccess(c.body, mine.txn)) {
          got.set(mine.v6, Date.now() - started);
        }
      }
      if (!pending().length) finish();
    };
    const onData = (chunk: Buffer) => {
      if (head === null) {
        inbox = Buffer.concat([inbox, chunk]);
        return check();
      }
      head = Buffer.concat([head, chunk]);
      let answer: BindAnswer | null;
      try {
        answer = bindAnswer(head);
        if (!answer) return;
        status = answer.status;
        publicAddress = bindOpened(answer);
      } catch (e) {
        return finish((e as Error).message);
      }
      head = null;
      inbox = Buffer.from(answer.rest);
      // A lost datagram is sent once more (never the ASSIGN: a second one is a protocol error).
      clearTimeout(stepTimer);
      resendTimer = setTimeout(() => {
        const again = pending().map(([, c]) => c.capsule);
        if (again.length) stream.write(Buffer.concat(again));
      }, Math.min(timeoutMs / 4, 1200));
      stepTimer = setTimeout(() => finish(), Math.min(timeoutMs, 3000));
      check();
    };
    const onError = (e: Error) => finish(head === null ? `the UDP tunnel broke: ${e.message}` : e.message);
    const onClose = () => finish(head === null ? undefined
      : "the proxy closed the connection instead of answering the bind request");
    stream.on("data", onData);
    stream.on("error", onError);
    stream.on("close", onClose);
    stepTimer = setTimeout(() => finish("no answer to the bind request"), timeoutMs);
    stream.write(Buffer.concat(out));
  });
}

/** The STUN server per family: IPv4 always, IPv6 with `both`, as in the launcher. */
export function bindAsks(v4: readonly [string, number], v6: readonly [string, number], both: boolean): BindAsk[] {
  return both ? [[false, v4[0], v4[1]], [true, v6[0], v6[1]]] : [[false, v4[0], v4[1]]];
}

/** One bind tunnel over plain TCP. */
export function probeBind(p: ParsedProxy, asks: readonly BindAsk[], timeoutMs: number): Promise<UdpReach> {
  const started = Date.now();
  return new Promise((resolve) => {
    let done = false;
    const tcp = createConnection({ host: bareHost(p.host), port: p.port });
    const fail = (why: string) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      tcp.destroy();
      resolve(udpReach(null, null, why));
    };
    const timer = setTimeout(() => fail("connect timeout"), timeoutMs);
    tcp.once("error", (e) => fail(`connect: ${e.message}`));
    tcp.once("connect", () => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      tcp.removeAllListeners("error");
      tcp.on("error", () => { /* bindProbeOn reports it */ });
      tcp.setNoDelay(true);
      void bindProbeOn(tcp, p, asks, timeoutMs, started).then(({ reach }) => {
        tcp.destroy();
        resolve(reach);
      });
    });
  });
}
