// TLS to an HTTP proxy (CONTRACT §2): the chain to the ShardX roots and the irreversible switch of
// client.rs, against a TLS server on loopback with the test CA of fixtures/proxy_tls (made by
// sdks/python/tests/fixtures/proxy_tls/gen.sh): roots A (primary) and B (backup), intermediates
// G1/G2/G3/G5, a stranger's root.
// Live: SHARDX_TEST_TLS_PROXY=host:port:user:pass node --test test/proxy-tls.test.mjs — on the built-in
// roots, or on a stand's with SHARDX_PROXY_TLS_ROOTS=roots.pem.
import { test, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { X509Certificate } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  EMBEDDED_ROOTS, PROXY_TLS_ROOTS_ENV, ProxyTlsError, connectProxyTls, generationOf, judgeChain, loadProxyTlsRoots,
  pemCertificates, proxyTlsFloorArg, proxyTlsRootsPemArg, readProxyTlsSticky, writeProxyTlsSticky,
} from "../dist/proxyTls.js";
import { parseProxy, probeProxy, probeTls, probeUdpReach, proxyTlsArgs, proxyToArg } from "../dist/proxy.js";
import { FIX, PUBLIC, fakeBindProxy, serverContext } from "./fake-bind-proxy.mjs";

const pem = (name) => readFileSync(`${FIX}${name}.pem`, "utf8");
const cert = (name, i = 0) => new X509Certificate(pemCertificates(pem(name))[i]);
const fresh = { primaryDistrusted: false, minGeneration: 0 };

let dir;
let sticky;
const savedEnv = process.env[PROXY_TLS_ROOTS_ENV];
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "shardx-tls-"));
  sticky = join(dir, "proxy_tls_sticky.json");
  process.env[PROXY_TLS_ROOTS_ENV] = `${FIX}roots.pem`;
});
afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
  if (savedEnv === undefined) delete process.env[PROXY_TLS_ROOTS_ENV];
  else process.env[PROXY_TLS_ROOTS_ENV] = savedEnv;
});

async function connect(bundle, opts = {}, ctxOpts = {}) {
  const f = await fakeBindProxy({ tls: serverContext(bundle, ctxOpts) });
  try {
    const { socket, trust } = await connectProxyTls("127.0.0.1", f.port, 3000, { stickyPath: sticky, ...opts });
    const seen = { trust, version: socket.getProtocol(), alpn: socket.alpnProtocol };
    socket.destroy();
    await new Promise((r) => setTimeout(r, 20));
    return { ...seen, sni: f.state.sni };
  } finally { f.close(); }
}

async function refused(bundle, want, opts = {}, ctxOpts = {}) {
  await assert.rejects(connect(bundle, opts, ctxOpts), (e) => e instanceof ProxyTlsError && want.test(e.message) || assert.fail(e.message));
}

test("generation in the name", () => {
  assert.equal(generationOf("ShardX Proxy Intermediate G12"), 12);
  assert.equal(generationOf("ShardX Proxy Intermediate"), null);
  assert.equal(generationOf("Something else"), null);
  assert.equal(generationOf("ShardX Proxy Intermediate G-1"), null);
  assert.equal(generationOf("ShardX Proxy Intermediate G99999999999"), null);
});

test("the sticky file only goes up", () => {
  const p = join(dir, "sub", "proxy_tls_sticky.json");
  assert.deepEqual(readProxyTlsSticky(p), fresh);
  writeProxyTlsSticky(p, { primaryDistrusted: false, minGeneration: 3 });
  assert.deepEqual(writeProxyTlsSticky(p, { primaryDistrusted: true, minGeneration: 1 }), { primaryDistrusted: true, minGeneration: 3 });
  assert.deepEqual(JSON.parse(readFileSync(p, "utf8")), { primary_distrusted: true, min_generation: 3 });
  writeFileSync(p, "{broken");
  assert.deepEqual(readProxyTlsSticky(p), fresh);
  assert.equal(proxyTlsFloorArg({ primaryDistrusted: false, minGeneration: 1 }), "--shardx-proxy-tls-floor=0,1");
  assert.equal(proxyTlsFloorArg({ primaryDistrusted: true, minGeneration: 7 }), "--shardx-proxy-tls-floor=1,7");
});

test("the rules over a peer chain", () => {
  const roots = { primary: cert("root_a"), backup: cert("root_b") };
  const chain = (n) => [cert(n, 0), cert(n, 1)];
  assert.deepEqual(judgeChain(chain("a_g1"), roots, fresh), { trust: "shardx", sticky: { primaryDistrusted: false, minGeneration: 1 } });
  assert.deepEqual(judgeChain(chain("b_g3"), roots, { primaryDistrusted: false, minGeneration: 2 }).sticky,
    { primaryDistrusted: true, minGeneration: 3 });
  assert.deepEqual(judgeChain(chain("s_g9"), roots, fresh), { trust: "public" });
  for (const [name, s, err, want] of [
    ["a_g1", { primaryDistrusted: false, minGeneration: 2 }, undefined, /generation 1 is older than 2/],
    ["a_g5", { primaryDistrusted: true, minGeneration: 3 }, "UNABLE_TO_GET_ISSUER_CERT_LOCALLY", /primary root after the switch/],
    ["a_nogen", fresh, undefined, /without a generation/],
    ["a_g1", fresh, "CERT_HAS_EXPIRED", /CERT_HAS_EXPIRED/],
    ["s_g9", fresh, "UNABLE_TO_GET_ISSUER_CERT_LOCALLY", /UNABLE_TO_GET_ISSUER/],
  ]) {
    assert.throws(() => judgeChain(chain(name), roots, s, err), want);
  }
  assert.throws(() => judgeChain([cert("a_direct")], roots, fresh), /without a generation/);
});

test("the embedded roots are the production primary then backup; the variable replaces them", () => {
  const embedded = EMBEDDED_ROOTS.map((p) => new X509Certificate(p));
  assert.equal(embedded[0].fingerprint256, "A2:06:B8:58:28:E2:E9:C0:A9:06:56:C2:C0:79:C1:EC:74:12:86:67:A9:1D:03:6F:6C:E0:4B:59:FA:C6:29:B7");
  assert.equal(embedded[1].fingerprint256, "A1:AA:EC:B1:50:30:AB:1A:68:BF:63:06:F5:EA:B1:74:B1:B3:AA:70:EA:15:08:85:DB:7C:2D:5D:DC:D5:E8:E2");
  assert.equal(embedded[0].subject, "CN=ShardX Proxy Root A");
  const roots = loadProxyTlsRoots();
  assert.equal(roots.primary.fingerprint256, cert("root_a").fingerprint256);
  assert.equal(roots.backup.fingerprint256, cert("root_b").fingerprint256);
  const arg = proxyTlsRootsPemArg();
  assert.ok(arg.startsWith("--shardx-proxy-tls-roots-pem="));
  assert.deepEqual(Buffer.from(arg.split("=")[1], "base64"), readFileSync(`${FIX}roots.pem`));
  process.env[PROXY_TLS_ROOTS_ENV] = `${FIX}root_a.pem`;
  assert.equal(loadProxyTlsRoots().backup, null);
  process.env[PROXY_TLS_ROOTS_ENV] = `${FIX}missing.pem`;
  assert.throws(() => loadProxyTlsRoots(), ProxyTlsError);
  assert.throws(() => proxyTlsRootsPemArg(), ProxyTlsError);
  delete process.env[PROXY_TLS_ROOTS_ENV];
  const fallback = loadProxyTlsRoots();
  assert.equal(fallback.primary.fingerprint256, embedded[0].fingerprint256);
  assert.equal(fallback.backup.fingerprint256, embedded[1].fingerprint256);
  assert.equal(proxyTlsRootsPemArg(), null, "the engine has them too: nothing to hand over");
});

test("the engine switches for TLS, and https:// for an HTTP proxy", () => {
  writeProxyTlsSticky(sticky, { primaryDistrusted: false, minGeneration: 2 });
  const args = proxyTlsArgs(sticky);
  assert.equal(args[0], "--shardx-proxy-tls-floor=0,2");
  assert.ok(args[1].startsWith("--shardx-proxy-tls-roots-pem="));
  delete process.env[PROXY_TLS_ROOTS_ENV];
  assert.deepEqual(proxyTlsArgs(sticky), ["--shardx-proxy-tls-floor=0,2"]);
  const p = parseProxy("http://u%40x:p%3A@10.0.0.1:8080");
  assert.equal(proxyToArg(p), "http://u%40x:p%3A@10.0.0.1:8080");
  assert.equal(proxyToArg(p, true), "https://u%40x:p%3A@10.0.0.1:8080");
  assert.equal(proxyToArg(parseProxy("socks5://h:1"), true), "socks5://h:1");
});

test("a chain of the primary root passes, TLS 1.3, no SNI for an IP, ALPN http/1.1", async () => {
  const r = await connect("a_g1");
  assert.equal(r.trust, "shardx");
  assert.equal(r.version, "TLSv1.3");
  assert.equal(r.alpn, "http/1.1");
  assert.deepEqual(r.sni, []);
  assert.deepEqual(readProxyTlsSticky(sticky), { primaryDistrusted: false, minGeneration: 1 });
});

test("a name goes as SNI (and this leaf names no host: refused)", async () => {
  // Listening where "localhost" resolves first, as the client will connect.
  const f = await fakeBindProxy({ tls: serverContext("a_g1"), host: "localhost" });
  try {
    await assert.rejects(connectProxyTls("localhost", f.port, 3000, { stickyPath: sticky }), /ERR_TLS_CERT_ALTNAME_INVALID/);
    assert.deepEqual(f.state.sni, ["localhost"]);
  } finally { f.close(); }
});

test("ours but wrong is refused without a second try", async () => {
  await refused("a_g1_other_ip", /certificate of the proxy: ERR_TLS_CERT_ALTNAME_INVALID/);
  await refused("a_g1_expired", /CERT_HAS_EXPIRED/);
  await refused("a_g1_outside", /certificate of the proxy/);
  await refused("a_nogen", /without a generation/);
  await refused("a_direct", /without a generation/);
  await refused("s_g9", /certificate of the proxy/);
  assert.deepEqual(readProxyTlsSticky(sticky), fresh);
});

test("generations and the switch to the backup root", async () => {
  assert.equal((await connect("a_g2")).trust, "shardx");
  await refused("a_g1", /generation 1 is older than 2/);
  assert.equal((await connect("b_g3")).trust, "shardx");
  assert.deepEqual(readProxyTlsSticky(sticky), { primaryDistrusted: true, minGeneration: 3 });
  await refused("a_g5", /primary root after the switch/);
  assert.equal((await connect("b_g3")).trust, "shardx");
});

test("TLS below 1.3 is refused", async () => {
  await refused("a_g1", /TLS/, {}, { maxTls12: true });
});

test("a public chain passes beside the ShardX roots; on the embedded roots the test CA is not ours", async () => {
  const publicRoots = [pem("stranger_root")];
  assert.equal((await connect("s_g9", { publicRoots })).trust, "public");
  await refused("a_g1_other_ip", /ERR_TLS_CERT_ALTNAME_INVALID/, { publicRoots });
  delete process.env[PROXY_TLS_ROOTS_ENV];
  assert.equal((await connect("s_g9", { publicRoots })).trust, "public");
  await refused("a_g1", /certificate of the proxy/);
  assert.equal(existsSync(sticky), false);
});

test("bind inside TLS", async () => {
  const f = await fakeBindProxy({ tls: serverContext("a_g1"), v6: false });
  try {
    const r = await probeTls(parseProxy(f.url()), 3000, true, { stickyPath: sticky });
    assert.ok(r.ok, r.error);
    assert.equal(r.trust, "shardx");
    assert.deepEqual(r.udp.families, ["ipv4"]);
    assert.equal(r.udp.publicAddress, PUBLIC);
    assert.ok(f.state.heads[0].includes("Connect-UDP-Bind: ?1"));
    assert.deepEqual(readProxyTlsSticky(sticky), { primaryDistrusted: false, minGeneration: 1 });
  } finally { f.close(); }
});

test("a wrong login inside TLS is not usable; a proxy without bind still has TLS; a plain one has none", async () => {
  let f = await fakeBindProxy({ tls: serverContext("a_g1") });
  try {
    const r = await probeTls(parseProxy(f.url("x")), 3000, true, { stickyPath: sticky });
    assert.ok(!r.ok);
    assert.equal(r.trust, "shardx");
    assert.match(r.error, /407/);
  } finally { f.close(); }
  f = await fakeBindProxy({ tls: serverContext("a_g1"), bind: false });
  try {
    const r = await probeTls(parseProxy(f.url()), 3000, true, { stickyPath: sticky });
    assert.ok(r.ok, r.error);
    assert.deepEqual(r.udp.families, []);
    assert.match(r.udp.error, /HTTP 400/);
  } finally { f.close(); }
  f = await fakeBindProxy();
  try {
    const r = await probeTls(parseProxy(f.url()), 2000, true, { stickyPath: sticky });
    assert.ok(!r.ok);
    assert.equal(r.trust, null);
    assert.ok(r.error);
  } finally { f.close(); }
});

test("a refused certificate sends nothing", async () => {
  const f = await fakeBindProxy({ tls: serverContext("a_g1_other_ip") });
  try {
    const r = await probeTls(parseProxy(f.url()), 3000, true, { stickyPath: sticky });
    assert.ok(!r.ok);
    assert.deepEqual(f.state.heads, [], "no request, no login through a refused TLS");
  } finally { f.close(); }
});

test("launch choice: auto takes TLS when it passes, stays plain when it does not", async () => {
  let f = await fakeBindProxy({ tls: serverContext("a_g1"), plainToo: true });
  try {
    const r = await probeProxy(parseProxy(f.url()), undefined, 3000, { stickyPath: sticky });
    assert.ok(r.tls && r.check.ok, r.check?.error);
    assert.deepEqual(r.udp.families, ["ipv4"], r.udp.error);
    assert.equal(f.state.tlsConnections, 1);
  } finally { f.close(); }
  f = await fakeBindProxy({ tls: serverContext("a_g1_other_ip"), plainToo: true });
  try {
    const r = await probeProxy(parseProxy(f.url()), undefined, 3000, { stickyPath: sticky });
    assert.ok(!r.tls);
    assert.match(r.check.error, /certificate/);
    assert.deepEqual(r.udp.families, ["ipv4"], r.udp.error);
  } finally { f.close(); }
});

test("launch choice: off never tries TLS; on and https:// are TLS even when the check fails", async () => {
  let f = await fakeBindProxy({ tls: serverContext("a_g1"), plainToo: true });
  try {
    const r = await probeProxy(parseProxy(f.url()), false, 3000, { stickyPath: sticky });
    assert.deepEqual([r.tls, r.check, f.state.tlsConnections], [false, null, 0]);
    assert.deepEqual(r.udp.families, ["ipv4"]);
  } finally { f.close(); }
  f = await fakeBindProxy();
  try {
    const r = await probeProxy(parseProxy(f.url()), true, 2000, { stickyPath: sticky });
    assert.ok(r.tls && !r.check.ok);
    assert.deepEqual(r.udp.families, []);
    assert.ok(r.udp.error);
  } finally { f.close(); }
  f = await fakeBindProxy({ tls: serverContext("a_g1") });
  try {
    const r = await probeProxy(parseProxy(f.url("p", "https")), false, 3000, { stickyPath: sticky });
    assert.ok(r.tls && r.check.ok, r.check?.error);
    assert.deepEqual(r.udp.families, ["ipv4"]);
  } finally { f.close(); }
});

const live = process.env.SHARDX_TEST_TLS_PROXY;
test("live: bind inside TLS with a ShardX chain",
  { skip: !live && "needs SHARDX_TEST_TLS_PROXY=host:port:user:pass" }, async () => {
    if (savedEnv === undefined) delete process.env[PROXY_TLS_ROOTS_ENV];
    else process.env[PROXY_TLS_ROOTS_ENV] = savedEnv;
    const [host, port, user, ...pass] = live.split(":");
    const p = { scheme: "http", host, port: Number(port), username: user, password: pass.join(":") };
    const r = await probeTls(p, 6000, true, { stickyPath: sticky });
    console.error(`live TLS: ok=${r.ok} trust=${r.trust} ${r.ms} ms, UDP ${JSON.stringify(r.udp.families)} public ${r.udp.publicAddress}, ${r.error ?? r.udp.error}`);
    assert.ok(r.ok, r.error);
    assert.equal(r.trust, "shardx");
    assert.ok(r.udp.webrtc, r.udp.error);
    assert.ok(readProxyTlsSticky(sticky).minGeneration >= 1);
    const plain = await probeUdpReach(p, 6000, false);
    assert.ok(plain.webrtc, plain.error);
    const bad = await probeTls({ ...p, password: `${p.password}x` }, 6000, false, { stickyPath: sticky });
    assert.ok(!bad.ok);
    assert.match(bad.error ?? "", /407/);
  });
