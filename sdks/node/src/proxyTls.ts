// TLS to an HTTP proxy on its own port, and the check of its certificate (CONTRACT §2).
//
// The proxy (TunnelMate) answers TLS on the same port as plain HTTP: it tells them apart by the
// first byte. TLS 1.3 only, no SNI for an IP, ALPN http/1.1 (the probe speaks nothing else).
//
// The certificate passes when its chain leads to one of the two ShardX roots (primary, backup),
// the leaf names the IP or host we connected to, it is in date and for serverAuth; on top, the
// irreversible switch of client.rs (proxyshard-platform, ps-proxy-tls):
//   • a chain from the backup root → the primary is distrusted from then on;
//   • the intermediate under the root is "ShardX Proxy Intermediate G<N>" → no generation below
//     the highest N seen is accepted.
// Both are kept in proxy_tls_sticky.json in the SDK's data folder and only ever go up. A chain
// that does not lead to a ShardX root at all (someone else's proxy with a public certificate) is
// checked against the public roots for the same IP or name; a chain that leads to a ShardX root
// but fails (expired, another IP, an old generation, the primary after the switch) is refused.
//
// OpenSSL verifies against one store (the ShardX roots and the public ones); the peer's chain is
// then followed by signature (X509Certificate.checkIssued + verify) to tell whose root it reached.
// Nothing is written to the socket before the verdict.
import { connect as tlsConnect, rootCertificates, type DetailedPeerCertificate, type TLSSocket } from "node:tls";
import { X509Certificate } from "node:crypto";
import { connect as netConnect, isIP, type Socket } from "node:net";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { homedir, platform } from "node:os";
import { dirname, join } from "node:path";

/** The two public ShardX roots, PEM: primary ("ShardX Proxy Root A", SHA-256 A2:06:B8:58…29:B7),
 *  then backup ("ShardX Proxy Root B", A1:AA:EC:B1…E8:E2). Public, not secret; used only for the
 *  connection to the proxy, never put in a system store. SHARDX_PROXY_TLS_ROOTS replaces them. */
export const EMBEDDED_ROOTS: readonly [string, string] = [
  // primary
  `-----BEGIN CERTIFICATE-----
MIICEDCCAbagAwIBAgIUC6bhP/I+q8ovU8OazyMkPkF630swCgYIKoZIzj0EAwIw
HjEcMBoGA1UEAwwTU2hhcmRYIFByb3h5IFJvb3QgQTAeFw0yNjEyMDQwODMzNTBa
Fw00NjExMzAwODMzNTBaMB4xHDAaBgNVBAMME1NoYXJkWCBQcm94eSBSb290IEEw
WTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARkdo3toaW8axN3yvjnFzN+ARd6kMAl
rA4HVGcOqZthSgbtnBV+NymbHY2Hd4nO8PEcF7RtL33edfYnnGwSEUKNo4HRMIHO
MA4GA1UdDwEB/wQEAwIBBjCBiwYDVR0eAQH/BIGAMH6gfDAKhwgAAAAAAAAAADAi
hyAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAADASghByZWxheS5zaGFy
ZHguY29tMA+CDWRjLnNoYXJkeC5jb20wEIIOaXNwLnNoYXJkeC5jb20wE4IRbW9i
aWxlLnNoYXJkeC5jb20wHQYDVR0OBBYEFHZor5XdFDO4bz+Cpgg4vIKjZ2UqMA8G
A1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIgQj+HXOfttd1lHhIokAk5
1MqKw/sKh9Q3vkl//JV0GIICIQDfuKYQ5HL/UwVQocLlAjkRFxmj8sU9/5+5oqD4
zpUBBQ==
-----END CERTIFICATE-----
`,
  // backup
  `-----BEGIN CERTIFICATE-----
MIICEDCCAbagAwIBAgIUTX8CZTtdPzOQ60Zl0y1ZJa73ckEwCgYIKoZIzj0EAwIw
HjEcMBoGA1UEAwwTU2hhcmRYIFByb3h5IFJvb3QgQjAeFw0yNjEyMDQwODMzNTBa
Fw00NjExMzAwODMzNTBaMB4xHDAaBgNVBAMME1NoYXJkWCBQcm94eSBSb290IEIw
WTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARlDYGwgA1ZNz32GiMJDmXK/WeWk947
AzSzTSls3X/v0a8d8myKUVZCDqkAECzGsCT7cXTQYVlcE+BEeGgNkFfko4HRMIHO
MA4GA1UdDwEB/wQEAwIBBjCBiwYDVR0eAQH/BIGAMH6gfDAKhwgAAAAAAAAAADAi
hyAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAADASghByZWxheS5zaGFy
ZHguY29tMA+CDWRjLnNoYXJkeC5jb20wEIIOaXNwLnNoYXJkeC5jb20wE4IRbW9i
aWxlLnNoYXJkeC5jb20wHQYDVR0OBBYEFNRd7sQQfDTkHEydcJfJ7JKxKTtGMA8G
A1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIhANAza4oAWPPnyTybwyKk
LmNn1E06ecbQvoCKG2pta56WAiBFN31NinEtW11XGyz8xl52SDA+oQ56CtTvHvtk
eNtZRg==
-----END CERTIFICATE-----
`,
];
/** Path to a PEM file (primary, then backup) that replaces the embedded roots; the stand's test CA. */
export const PROXY_TLS_ROOTS_ENV = "SHARDX_PROXY_TLS_ROOTS";
export const PROXY_TLS_STICKY_FILE = "proxy_tls_sticky.json";

export type ProxyTlsTrust = "shardx" | "public";

export class ProxyTlsError extends Error {}

export interface ProxyTlsRoots {
  primary: X509Certificate;
  /** null with a one-root file, as on a stand. */
  backup: X509Certificate | null;
}

/** What the client remembers between connections (client.rs `Sticky`). */
export interface ProxyTlsSticky {
  primaryDistrusted: boolean;
  minGeneration: number;
}

/** The SDK's data folder, as `defaultCacheDir()`. */
function defaultDataDir(): string {
  const plat = platform();
  if (plat === "darwin") return join(homedir(), "Library", "Application Support", "shardx-sdk");
  if (plat === "win32") return join(process.env.LOCALAPPDATA ?? homedir(), "shardx-sdk");
  return join(process.env.XDG_CACHE_HOME ?? join(homedir(), ".cache"), "shardx-sdk");
}

export function defaultProxyTlsStickyPath(): string {
  return join(defaultDataDir(), PROXY_TLS_STICKY_FILE);
}

/** The remembered floor; a missing or broken file is the starting one. */
export function readProxyTlsSticky(path = defaultProxyTlsStickyPath()): ProxyTlsSticky {
  try {
    const d = JSON.parse(readFileSync(path, "utf8")) as Record<string, unknown>;
    const gen = d["min_generation"];
    return {
      primaryDistrusted: d["primary_distrusted"] === true,
      minGeneration: Number.isInteger(gen) && (gen as number) >= 0 && (gen as number) < 2 ** 32 ? gen as number : 0,
    };
  } catch {
    return { primaryDistrusted: false, minGeneration: 0 };
  }
}

/** Merges `s` into the file (only up) and returns what it now holds. */
export function writeProxyTlsSticky(path: string | undefined, s: ProxyTlsSticky): ProxyTlsSticky {
  const file = path ?? defaultProxyTlsStickyPath();
  const old = readProxyTlsSticky(file);
  const merged = {
    primaryDistrusted: old.primaryDistrusted || s.primaryDistrusted,
    minGeneration: Math.max(old.minGeneration, s.minGeneration),
  };
  mkdirSync(dirname(file), { recursive: true });
  const tmp = `${file}.${process.pid}.tmp`;
  writeFileSync(tmp, JSON.stringify({ primary_distrusted: merged.primaryDistrusted, min_generation: merged.minGeneration }));
  renameSync(tmp, file);
  return merged;
}

/** `--shardx-proxy-tls-floor=<0|1>,<N>` for the engine. */
export function proxyTlsFloorArg(s: ProxyTlsSticky): string {
  return `--shardx-proxy-tls-floor=${s.primaryDistrusted ? 1 : 0},${s.minGeneration}`;
}

/** Every CERTIFICATE block, PEM, in order. */
export function pemCertificates(text: string): string[] {
  return text.match(/-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/g) ?? [];
}

/** `--shardx-proxy-tls-roots-pem=<base64 of the file>` for the engine (it reads no paths in its
 *  sandbox); null without SHARDX_PROXY_TLS_ROOTS. An unreadable file throws. */
export function proxyTlsRootsPemArg(): string | null {
  const path = process.env[PROXY_TLS_ROOTS_ENV];
  if (!path) return null;
  let data: Buffer;
  try { data = readFileSync(path); } catch (e) {
    throw new ProxyTlsError(`${PROXY_TLS_ROOTS_ENV}=${path}: ${(e as Error).message}`);
  }
  return `--shardx-proxy-tls-roots-pem=${data.toString("base64")}`;
}

/** The ShardX roots: SHARDX_PROXY_TLS_ROOTS when set, else the embedded ones; null when empty. */
export function loadProxyTlsRoots(): ProxyTlsRoots | null {
  const path = process.env[PROXY_TLS_ROOTS_ENV];
  let pems: string[];
  if (path) {
    try { pems = pemCertificates(readFileSync(path, "utf8")); } catch (e) {
      throw new ProxyTlsError(`${PROXY_TLS_ROOTS_ENV}=${path}: ${(e as Error).message}`);
    }
    if (pems.length < 1 || pems.length > 2) {
      throw new ProxyTlsError(`${PROXY_TLS_ROOTS_ENV}=${path}: expected the primary and the backup root, found ${pems.length} certificates`);
    }
  } else {
    pems = EMBEDDED_ROOTS.flatMap(pemCertificates);
  }
  if (!pems.length) return null;
  return { primary: new X509Certificate(pems[0]), backup: pems[1] ? new X509Certificate(pems[1]) : null };
}

/** N of "… G<N>", as `ps_proxy_tls::generation_of`. */
export function generationOf(commonName: string): number | null {
  const i = commonName.lastIndexOf(" G");
  if (i < 0) return null;
  const tail = commonName.slice(i + 2);
  if (!/^[0-9]+$/.test(tail)) return null;
  const n = Number(tail);
  return n < 2 ** 32 ? n : null;
}

export function commonName(cert: X509Certificate): string | null {
  const line = cert.subject.split("\n").find((l) => l.startsWith("CN="));
  return line ? line.slice(3) : null;
}

function issuedBy(child: X509Certificate, parent: X509Certificate): boolean {
  try {
    return child.checkIssued(parent) && child.verify(parent.publicKey);
  } catch {
    return false;
  }
}

/** Follows the chain from the leaf by signature up to one of `roots`: that root and the
 *  certificate it signed (null when it signed the leaf itself); null when it reaches none. */
export function pathToRoot(
  chain: X509Certificate[], roots: X509Certificate[],
): { root: X509Certificate; signed: X509Certificate | null } | null {
  let cur = chain[0];
  const seen = new Set<X509Certificate>();
  for (let depth = 0; cur && depth < 8; depth++) {
    const root = roots.find((r) => issuedBy(cur, r));
    if (root) return { root, signed: cur === chain[0] ? null : cur };
    seen.add(cur);
    const next = chain.find((c) => !seen.has(c) && issuedBy(cur, c));
    if (!next) return null;
    cur = next;
  }
  return null;
}

/**
 * The verdict on a peer chain (leaf first): `authorizationError` is OpenSSL's (or the name
 * check's) for the store of ShardX + public roots. Returns the trust and, for a ShardX chain,
 * the new floor to remember; throws ProxyTlsError.
 */
export function judgeChain(
  chain: X509Certificate[], roots: ProxyTlsRoots | null, sticky: ProxyTlsSticky, authorizationError?: string,
): { trust: ProxyTlsTrust; sticky?: ProxyTlsSticky } {
  const ours = roots && chain.length
    ? pathToRoot(chain, [roots.primary, ...(roots.backup ? [roots.backup] : [])]) : null;
  if (!ours) {
    if (authorizationError) throw new ProxyTlsError(`certificate of the proxy: ${authorizationError}`);
    return { trust: "public" };
  }
  const viaBackup = roots!.backup !== null && ours.root === roots!.backup;
  if (sticky.primaryDistrusted && !viaBackup) {
    throw new ProxyTlsError("certificate of the proxy: chain of the primary root after the switch to the backup root");
  }
  if (authorizationError) throw new ProxyTlsError(`certificate of the proxy: ${authorizationError}`);
  // The generation is the intermediate's that the root signed.
  const gen = ours.signed ? generationOf(commonName(ours.signed) ?? "") : null;
  if (gen === null) throw new ProxyTlsError("intermediate without a generation");
  if (gen < sticky.minGeneration) {
    throw new ProxyTlsError(`intermediate generation ${gen} is older than ${sticky.minGeneration}`);
  }
  return { trust: "shardx", sticky: { primaryDistrusted: sticky.primaryDistrusted || viaBackup, minGeneration: gen } };
}

/** The peer's certificates as Node orders them (leaf first, then each issuer it found). */
function peerChain(sock: TLSSocket): X509Certificate[] {
  const out: X509Certificate[] = [];
  const seen = new Set<string>();
  let c = sock.getPeerCertificate(true) as DetailedPeerCertificate | undefined;
  while (c && c.raw && !seen.has(c.fingerprint256)) {
    seen.add(c.fingerprint256);
    out.push(new X509Certificate(c.raw));
    c = c.issuerCertificate;
  }
  return out;
}

export interface ProxyTlsOptions {
  /** proxy_tls_sticky.json; default: the SDK's data folder. */
  stickyPath?: string;
  /** The public roots, PEM; default: Node's bundled Mozilla store (`tls.rootCertificates`). */
  publicRoots?: readonly string[];
}

/**
 * TLS to the proxy over `raw` (a TCP connection to it, open or opening) with its certificate
 * checked: the TLS socket and whose root the chain reached. A ShardX chain raises the floor in
 * the sticky file. Rejects with ProxyTlsError; nothing has been written to the socket.
 */
export function secureProxySocket(
  raw: Socket, host: string, timeoutMs = 6000, opts: ProxyTlsOptions = {},
): Promise<{ socket: TLSSocket; trust: ProxyTlsTrust }> {
  const bare = host.replace(/^\[+/, "").replace(/\]+$/, "");
  let roots: ProxyTlsRoots | null;
  try { roots = loadProxyTlsRoots(); } catch (e) { raw.destroy(); return Promise.reject(e); }
  const sticky = readProxyTlsSticky(opts.stickyPath);
  const anchors = roots
    ? (sticky.primaryDistrusted ? (roots.backup ? [roots.backup] : []) : [roots.primary, ...(roots.backup ? [roots.backup] : [])])
    : [];
  return new Promise((resolve, reject) => {
    let settled = false;
    raw.setNoDelay(true);
    const sock = tlsConnect({
      socket: raw,
      // An IP gets no SNI and is matched against the IP addresses of the leaf.
      servername: isIP(bare) ? "" : bare,
      host: bare,
      ca: [...anchors.map((c) => c.toString()), ...(opts.publicRoots ?? rootCertificates)],
      minVersion: "TLSv1.3",
      ALPNProtocols: ["http/1.1"],
      // Judged below, before anything is written.
      rejectUnauthorized: false,
    });
    const fail = (why: string | Error) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      sock.destroy();
      raw.destroy();
      reject(why instanceof ProxyTlsError ? why : new ProxyTlsError(typeof why === "string" ? why : `TLS: ${why.message}`));
    };
    const timer = setTimeout(() => fail("TLS handshake timeout"), timeoutMs);
    timer.unref?.();
    const onRawError = (e: Error) => fail(e);
    raw.once("error", onRawError);
    sock.once("error", (e) => fail(e));
    sock.once("close", () => fail("the proxy closed the connection during the TLS handshake"));
    sock.once("secureConnect", () => {
      if (settled) return;
      try {
        const authError = sock.authorized ? undefined : String(sock.authorizationError ?? "not authorized");
        const verdict = judgeChain(peerChain(sock), roots, sticky, authError);
        if (verdict.sticky) writeProxyTlsSticky(opts.stickyPath, verdict.sticky);
        settled = true;
        clearTimeout(timer);
        raw.off("error", onRawError);
        sock.removeAllListeners("error");
        sock.removeAllListeners("close");
        // The caller listens from here on; a late error must not go unheard.
        sock.on("error", () => { /* reported by whoever reads the socket */ });
        resolve({ socket: sock, trust: verdict.trust });
      } catch (e) {
        fail(e as Error);
      }
    });
  });
}

/**
 * TLS to the proxy at host:port with its certificate checked: the socket and whose root the
 * chain reached. A ShardX chain raises the floor in the sticky file. Rejects with
 * ProxyTlsError; nothing has been written to the socket.
 */
export function connectProxyTls(
  host: string, port: number, timeoutMs = 6000, opts: ProxyTlsOptions = {},
): Promise<{ socket: TLSSocket; trust: ProxyTlsTrust }> {
  const bare = host.replace(/^\[+/, "").replace(/\]+$/, "");
  return secureProxySocket(netConnect({ host: bare, port }), bare, timeoutMs, opts);
}
