// Proxy URL parsing + UDP probe: SOCKS5 UDP_ASSOCIATE, HTTP bound UDP; TLS to
// an HTTP proxy on the same port. Mirrors the launcher's pre-launch checks that
// gate whether to enable QUIC, which WebRTC policy to apply and whether the
// engine gets `https://` to the proxy.
import { randomBytes } from 'node:crypto';
import { createSocket } from 'node:dgram';
import { createConnection, isIPv6, type Socket } from 'node:net';
import { bindAsks, bindProbeOn, ipv6Bytes, probeBind } from './connectUdp.js';
import {
  connectProxyTls,
  ProxyTlsError,
  proxyTlsFloorArg,
  proxyTlsRootsPemArg,
  readProxyTlsSticky,
  type ProxyTlsOptions,
  type ProxyTlsTrust,
} from './proxyTls.js';

// IP literals so the relay doesn't need DNS; Google first, as in the launcher.
// 162.159.207.55 and Nextcloud's 18.197.99.114 went silent by 12.2026.
const STUN_TARGETS: ReadonlyArray<readonly [string, number]> = [
  ['74.125.250.129', 19302], // stun.l.google.com
  ['162.159.207.0', 3478], // stun.cloudflare.com
];
// The same over IPv6 (#179): a relay may carry UDP to one family only.
const STUN_TARGETS_V6: ReadonlyArray<readonly [string, number]> = [
  ['2001:4860:4864:5:8000::1', 19302], // stun.l.google.com
  ['2606:4700:49::', 3478], // stun.cloudflare.com
];
const STUN_MAGIC = Buffer.from([0x21, 0x12, 0xa4, 0x42]);

export interface ParsedProxy {
  scheme: 'socks5' | 'http' | 'https';
  host: string;
  port: number;
  username?: string;
  password?: string;
  /** https: proxy_tls_sticky.json for the check of the proxy's certificate (default: the SDK's
   *  data folder). The SDK's own requests through an https proxy (geo, Widevine) use it. */
  tlsStickyPath?: string;
}

/** The same HTTP proxy with TLS on its port (`https://`), as a launch with TLS uses it. */
export function proxyViaTls(p: ParsedProxy, stickyPath?: string): ParsedProxy {
  return { ...p, scheme: p.scheme === 'http' ? 'https' : p.scheme, tlsStickyPath: stickyPath };
}

export function parseProxy(url: string): ParsedProxy {
  const u = new URL(url);
  const scheme = (u.protocol.replace(':', '') || 'socks5').toLowerCase();
  if (scheme !== 'socks5' && scheme !== 'http' && scheme !== 'https') {
    throw new Error(`Unsupported proxy scheme: ${scheme}`);
  }
  if (!u.hostname || !u.port) {
    throw new Error(`Proxy URL must include host and port: ${url}`);
  }
  return {
    scheme: scheme as ParsedProxy['scheme'],
    host: u.hostname,
    port: Number(u.port),
    username: u.username ? decodeURIComponent(u.username) : undefined,
    password: u.password ? decodeURIComponent(u.password) : undefined,
  };
}

/** Format as the ShardX engine's `--proxy-server` argument.  Includes
 *  URL-encoded `user:pass@` when present — the ShardX fork honours
 *  inline credentials in `--proxy-server` (stock Chromium does not)
 *  so this is the only mechanism the SDK needs to authenticate
 *  SOCKS5 / HTTP-proxy traffic.  Mirrors the launcher's Rust
 *  `ProxyEntry::to_proxy_server_arg` exactly. */
export function proxyToArg(p: ParsedProxy, tls = false): string {
  // TLS: an HTTP proxy goes as https:// (same port, TCP and UDP inside TLS); https:// is TLS anyway.
  const scheme = tls && p.scheme === 'http' ? 'https' : p.scheme;
  const hostPort = `${p.host}:${p.port}`;
  if (p.username || p.password) {
    const u = encodeURIComponent(p.username ?? '');
    const pw = encodeURIComponent(p.password ?? '');
    return `${scheme}://${u}:${pw}@${hostPort}`;
  }
  return `${scheme}://${hostPort}`;
}

/** The engine's switches for TLS to the proxy: the sticky floor, and the roots of
 *  SHARDX_PROXY_TLS_ROOTS (base64 of the file: the engine reads no paths) when set. */
export function proxyTlsArgs(stickyPath?: string): string[] {
  const roots = proxyTlsRootsPemArg();
  return [proxyTlsFloorArg(readProxyTlsSticky(stickyPath)), ...(roots ? [roots] : [])];
}

/** What the relay carried, by destination family (#179): RTT in ms. */
export interface UdpReach {
  v4Ms: number | null;
  v6Ms: number | null;
  /** The faster family's RTT; null when neither came back. */
  ms: number | null;
  /** QUIC sends names, so either family carries it; where it fails, Chrome uses TCP. */
  quic: boolean;
  /** WebRTC through the relay needs IPv4: its peers and most STUN/TURN servers are IPv4. */
  webrtc: boolean;
  families: ('ipv4' | 'ipv6')[];
  /** Why no family came back, in the launcher's words; absent when one did. */
  error?: string;
  /** HTTP bind: the tunnel's outside address ("ip:port"), from Proxy-Public-Address. */
  publicAddress?: string;
}

export function udpReach(v4Ms: number | null, v6Ms: number | null, error?: string): UdpReach {
  const both = [v4Ms, v6Ms].filter((m): m is number => m !== null);
  const families: ('ipv4' | 'ipv6')[] = [];
  if (v4Ms !== null) families.push('ipv4');
  if (v6Ms !== null) families.push('ipv6');
  const ms = both.length ? Math.min(...both) : null;
  const reach: UdpReach = { v4Ms, v6Ms, ms, quic: ms !== null, webrtc: v4Ms !== null, families };
  if (error !== undefined && ms === null) reach.error = error;
  return reach;
}

/** Return UDP RTT (ms) through the proxy's relay, or null if unavailable. */
export async function probeUdp(p: ParsedProxy, timeoutMs = 6000): Promise<number | null> {
  return (await probeUdpReach(p, timeoutMs, false)).ms;
}

/** Which families the proxy carries UDP to (#179): SOCKS5 by UDP_ASSOCIATE,
 *  HTTP by bound UDP, HTTPS by bound UDP inside TLS (`probeTls`). `both = false`
 *  stops at IPv4, which alone decides the launch; through SOCKS5, IPv6 is still
 *  asked when IPv4 stayed silent, and never before IPv4 is decided (#226). */
export async function probeUdpReach(
  p: ParsedProxy,
  timeoutMs = 6000,
  both = true,
): Promise<UdpReach> {
  if (p.scheme === 'http')
    return probeBind(p, bindAsks(STUN_TARGETS[0], STUN_TARGETS_V6[0], both), timeoutMs);
  if (p.scheme === 'https') {
    const tls = await probeTls(p, timeoutMs, both);
    return tls.trust ? tls.udp : udpReach(null, null, tls.error);
  }
  if (p.scheme !== 'socks5') return udpReach(null, null);
  const noUdp = 'no UDP came back through the SOCKS5 relay';
  const started = Date.now();
  const assoc = await associate(p, timeoutMs);
  if (!assoc) return udpReach(null, null, noUdp);
  try {
    const left = Math.max(0, timeoutMs - (Date.now() - started));
    const got = await stunThroughRelay(assoc.host, assoc.port, left, both, started);
    return udpReach(got.v4, got.v6, noUdp);
  } finally {
    // RFC 1928: the relay lives as long as this control connection.
    assoc.tcp.destroy();
  }
}

/** TLS to an HTTP proxy on its own port (CONTRACT §2): the handshake, the certificate
 *  (proxyTls.ts) and an HTTP answer inside, with UDP by bind inside TLS as the engine sends it. */
export interface TlsReach {
  /** The proxy answered HTTP inside TLS and took the login. */
  ok: boolean;
  /** TCP connect + TLS handshake, ms. */
  ms: number | null;
  /** Whose root the chain led to; null when the handshake or the certificate failed. */
  trust: ProxyTlsTrust | null;
  /** Why TLS is not usable; absent when it is. */
  error?: string;
  udp: UdpReach;
}

/** TLS to an HTTP(S) proxy on its port, the certificate checked by the ShardX rules, then the
 *  bind request inside TLS. A ShardX chain raises the floor in the sticky file
 *  (`opts.stickyPath`, default: the SDK's data folder). */
export async function probeTls(
  p: ParsedProxy,
  timeoutMs = 6000,
  both = true,
  opts: ProxyTlsOptions = {},
): Promise<TlsReach> {
  if (p.scheme !== 'http' && p.scheme !== 'https') {
    return {
      ok: false,
      ms: null,
      trust: null,
      error: 'TLS to the proxy is for HTTP proxies',
      udp: udpReach(null, null),
    };
  }
  const started = Date.now();
  let conn;
  try {
    conn = await connectProxyTls(p.host, p.port, timeoutMs, opts);
  } catch (e) {
    const why = e instanceof ProxyTlsError ? e.message : String((e as Error)?.message ?? e);
    return { ok: false, ms: null, trust: null, error: why, udp: udpReach(null, null) };
  }
  const ms = Date.now() - started;
  try {
    const { status, reach } = await bindProbeOn(
      conn.socket,
      p,
      bindAsks(STUN_TARGETS[0], STUN_TARGETS_V6[0], both),
      timeoutMs,
      started,
    );
    if (status === null)
      return {
        ok: false,
        ms,
        trust: conn.trust,
        error: `no HTTP answer inside TLS: ${reach.error}`,
        udp: reach,
      };
    if (status === 407)
      return {
        ok: false,
        ms,
        trust: conn.trust,
        error: 'the proxy did not accept the login (HTTP 407)',
        udp: reach,
      };
    return { ok: true, ms, trust: conn.trust, udp: reach };
  } finally {
    conn.socket.destroy();
  }
}

/** An engine without the ShardX proxy roots checks an https:// proxy against the system roots and
 *  refuses ours: an http:// proxy goes to it without TLS. */
export const ENGINE_WITHOUT_PROXY_ROOTS =
  'this engine does not check the ShardX proxy roots (an older build ' +
  'refuses https:// to the proxy): going without TLS; update the engine for TLS';

/** What a launch does with the proxy: the UDP it can count on, whether the engine gets TLS,
 *  and the TLS check (null when none ran). An https:// proxy and `proxyTls: true` are TLS
 *  whatever the check says (the engine checks the certificate itself and refuses a bad one);
 *  `false` is plain; undefined asks both side by side and takes TLS when it passed.
 *  `opts.engineTls` (default true): the engine checks the ShardX proxy roots
 *  (`checksProxyRoots`); without them an http:// proxy stays plain whatever `proxyTls` says,
 *  and the check says why. `opts.both`: IPv6 too (the launch needs IPv4 only). */
export async function probeProxy(
  p: ParsedProxy,
  proxyTls: boolean | undefined,
  timeoutMs = 6000,
  opts: ProxyTlsOptions & { both?: boolean; engineTls?: boolean } = {},
): Promise<{ udp: UdpReach; tls: boolean; check: TlsReach | null }> {
  const both = opts.both ?? false;
  if (p.scheme === 'socks5')
    return { udp: await probeUdpReach(p, timeoutMs, both), tls: false, check: null };
  if (p.scheme === 'http' && opts.engineTls === false && proxyTls !== false) {
    const check: TlsReach = {
      ok: false,
      ms: null,
      trust: null,
      error: ENGINE_WITHOUT_PROXY_ROOTS,
      udp: udpReach(null, null),
    };
    return { udp: await probeUdpReach(p, timeoutMs, both), tls: false, check };
  }
  if (p.scheme === 'https' || proxyTls === true) {
    const check = await probeTls(p, timeoutMs, both, opts);
    return { udp: check.trust ? check.udp : udpReach(null, null, check.error), tls: true, check };
  }
  if (proxyTls === false)
    return { udp: await probeUdpReach(p, timeoutMs, both), tls: false, check: null };
  const [plain, check] = await Promise.all([
    probeUdpReach(p, timeoutMs, both),
    probeTls(p, timeoutMs, both, opts),
  ]);
  return check.ok ? { udp: check.udp, tls: true, check } : { udp: plain, tls: false, check };
}

/** SOCKS5 greeting, login and UDP_ASSOCIATE; the relay's address, with the
 *  control connection left open. */
function associate(
  p: ParsedProxy,
  timeoutMs: number,
): Promise<{ tcp: Socket; host: string; port: number } | null> {
  return new Promise(resolve => {
    let settled = false;
    const tcp = createConnection({ host: p.host, port: p.port }, () => {
      // Greet: ver=5, nmethods=2, methods=[0x00 no-auth, 0x02 user/pass]
      tcp.write(Buffer.from([0x05, 0x02, 0x00, 0x02]));
    });
    const finish = (v: { tcp: Socket; host: string; port: number } | null) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      tcp.removeAllListeners('data');
      if (!v) tcp.destroy();
      resolve(v);
    };
    const timer = setTimeout(() => finish(null), timeoutMs);
    tcp.on('error', () => finish(null));
    tcp.on('close', () => finish(null));

    let state: 'greet' | 'auth' | 'assoc' = 'greet';
    let buf = Buffer.alloc(0);
    const associateCmd = Buffer.from([0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
    tcp.on('data', (chunk: Buffer) => {
      buf = Buffer.concat([buf, chunk]);
      if (state === 'greet' && buf.length >= 2) {
        const method = buf[1];
        buf = buf.subarray(2);
        if (method === 0x02) {
          if (!p.username || !p.password) return finish(null);
          const u = Buffer.from(p.username);
          const pw = Buffer.from(p.password);
          tcp.write(
            Buffer.concat([Buffer.from([0x01, u.length]), u, Buffer.from([pw.length]), pw]),
          );
          state = 'auth';
        } else if (method === 0x00) {
          tcp.write(associateCmd);
          state = 'assoc';
        } else {
          return finish(null);
        }
      }
      if (state === 'auth' && buf.length >= 2) {
        if (buf[1] !== 0x00) return finish(null);
        buf = buf.subarray(2);
        tcp.write(associateCmd);
        state = 'assoc';
      }
      if (state === 'assoc' && buf.length >= 10) {
        if (buf[1] !== 0x00) return finish(null);
        const atyp = buf[3];
        const len = atyp === 0x01 ? 4 : atyp === 0x04 ? 16 : 0;
        if (!len) return finish(null);
        if (buf.length < 4 + len + 2) return;
        const addr = buf.subarray(4, 4 + len);
        const port = buf.readUInt16BE(4 + len);
        let host =
          len === 4
            ? Array.from(addr).join('.')
            : Array.from({ length: 8 }, (_, i) => addr.readUInt16BE(i * 2).toString(16)).join(':');
        // An unspecified BND.ADDR means "where you reached me".
        if (addr.every(b => b === 0)) host = tcp.remoteAddress ?? p.host;
        finish({ tcp, host, port });
      }
    });
  });
}

/** A STUN Binding Request in a SOCKS5 UDP header of its family (ATYP 1 or 4). */
function stunWrap(ip: string, port: number, txn: Buffer): Buffer {
  const addr = isIPv6(ip) ? ipv6Bytes(ip) : Buffer.from(ip.split('.').map(Number));
  const portBuf = Buffer.alloc(2);
  portBuf.writeUInt16BE(port, 0);
  return Buffer.concat([
    Buffer.from([0x00, 0x00, 0x00, isIPv6(ip) ? 0x04 : 0x01]),
    addr,
    portBuf,
    Buffer.from([0x00, 0x01, 0x00, 0x00]),
    STUN_MAGIC,
    txn,
  ]);
}

/** The txn-ids (hex) of every STUN Binding Success anywhere in a relayed datagram: the cookie and
 *  our random txn-id decide, not the wrapper, which some relays fill in their own way (RSV, FRAG,
 *  ATYP or none; #226). */
export function stunSuccessTxns(msg: Buffer): string[] {
  const out: string[] = [];
  for (let i = 0; i + 20 <= msg.length; i++) {
    if (msg[i] === 0x01 && msg[i + 1] === 0x01 && msg.subarray(i + 4, i + 8).equals(STUN_MAGIC)) {
      out.push(msg.subarray(i + 8, i + 20).toString('hex'));
    }
  }
  return out;
}

/** STUN through the relay one family at a time, IPv4 first: a relay that drops the whole
 *  association over an IPv6 datagram lost the IPv4 answer too when both went out together (#226).
 *  Each family asks its first server, its next one halfway through its window; an answer counts
 *  whenever it comes. IPv6 is asked when `both`, or when IPv4 stayed silent (#179). */
export function stunThroughRelay(
  relayHost: string,
  relayPort: number,
  timeoutMs: number,
  both: boolean,
  started: number,
  targets: {
    v4: ReadonlyArray<readonly [string, number]>;
    v6: ReadonlyArray<readonly [string, number]>;
  } = { v4: STUN_TARGETS, v6: STUN_TARGETS_V6 },
): Promise<{ v4: number | null; v6: number | null }> {
  return new Promise(resolve => {
    const udp = createSocket(isIPv6(relayHost) ? 'udp6' : 'udp4');
    const setup = Date.now() - started;
    const deadline = Date.now() + timeoutMs;
    const got: { v4: number | null; v6: number | null } = { v4: null, v6: null };
    const asked = new Map<string, { fam: 'v4' | 'v6'; sent: number }>();
    let phase: 'v4' | 'v6' = 'v4';
    let timers: NodeJS.Timeout[] = [];
    let finished = false;
    const finish = () => {
      if (finished) return;
      finished = true;
      timers.forEach(clearTimeout);
      clearTimeout(overall);
      try {
        udp.close();
      } catch {
        /* ignore */
      }
      resolve(got);
    };
    const overall = setTimeout(finish, timeoutMs);
    const ask = (fam: 'v4' | 'v6', [ip, port]: readonly [string, number]) => {
      const txn = randomBytes(12);
      asked.set(txn.toString('hex'), { fam, sent: Date.now() });
      udp.send(stunWrap(ip, port, txn), relayPort, relayHost, () => {
        /* a lost send is a silent family */
      });
    };
    const run = (fam: 'v4' | 'v6', windowMs: number) => {
      timers.forEach(clearTimeout);
      phase = fam;
      const servers = targets[fam];
      if (!servers.length || windowMs <= 0) return next();
      ask(fam, servers[0]);
      timers = [
        setTimeout(() => {
          if (got[fam] === null) servers.slice(1).forEach(s => ask(fam, s));
        }, windowMs / 2),
        setTimeout(next, windowMs),
      ];
    };
    // IPv4 decided: IPv6 next, or done.
    const next = () => {
      if (phase === 'v6' || (got.v4 !== null && !both)) return finish();
      const left = deadline - Date.now();
      const rtt = got.v4 === null ? null : got.v4 - setup;
      run(
        'v6',
        rtt === null ? left : Math.min(left, Math.max(1000, Math.min(2 * rtt, timeoutMs / 2))),
      );
    };
    udp.on('error', finish);
    udp.on('message', msg => {
      for (const txn of stunSuccessTxns(msg)) {
        const a = asked.get(txn);
        if (!a || got[a.fam] !== null) continue;
        got[a.fam] = setup + (Date.now() - a.sent);
        if (a.fam === phase || (got.v4 !== null && !both)) next();
      }
    });
    run('v4', timeoutMs / 2);
  });
}
