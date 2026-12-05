// With TLS to the proxy, the SDK's own requests before the launch (geo, Widevine) go to the proxy
// over TLS too, its certificate checked as the probe checks it, while the sites behind it keep the
// ordinary public roots. A fake TLS proxy on loopback with the test CA of fixtures/proxy_tls.
// Live: SHARDX_TEST_TLS_ROUTE_PROXY=host:port:user:pass node --test test/tls-route.test.mjs
import { test, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:net";
import { Duplex } from "node:stream";
import { TLSSocket } from "node:tls";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { geoCheckVia } from "../dist/geo.js";
import { fetchWidevine, cdmVersionOf } from "../dist/widevine.js";
import { parseProxy, proxyToArg, proxyViaTls } from "../dist/proxy.js";
import { PROXY_TLS_ROOTS_ENV, readProxyTlsSticky, writeProxyTlsSticky } from "../dist/proxyTls.js";
import { FIX, serverContext } from "./fake-bind-proxy.mjs";

const GEO = { status: "success", query: "203.0.113.77", country: "Netherlands", countryCode: "NL", regionName: "NH",
  city: "Amsterdam", isp: "Test", timezone: "Europe/Amsterdam", lat: 52.4, lon: 4.9 };
const AUTH = `proxy-authorization: Basic ${Buffer.from("u:p").toString("base64")}`;

/** A plain duplex over `s` that starts with `first`: TLS can be layered on anything this way. */
function bridge(s, first) {
  const d = new Duplex({ read() {}, write(chunk, _e, cb) { s.write(chunk, cb); }, final(cb) { s.end(); cb(); } });
  if (first) d.push(first);
  s.on("data", (x) => d.push(x));
  s.on("end", () => d.push(null));
  s.on("close", () => d.destroy());
  s.on("error", () => d.destroy());
  return d;
}

function readHead(s) {
  return new Promise((resolve) => {
    let buf = Buffer.alloc(0);
    const on = (c) => {
      buf = Buffer.concat([buf, c]);
      const end = buf.indexOf("\r\n\r\n");
      if (end >= 0) { s.off("data", on); resolve(buf.subarray(0, end).toString("latin1")); }
    };
    s.on("data", on);
  });
}

/** TLS on its port (`proxyBundle`); a CONNECT to port 80 gets the geo JSON; inside a CONNECT to
 *  port 443 it plays the site with `siteBundle`, which the client must refuse. */
async function fakeTlsProxy(proxyBundle = "a_g1", siteBundle = "a_g1") {
  const state = { requests: [], sni: [], tls: 0, siteHello: false, siteSecure: false };
  const server = createServer((c) => {
    c.on("error", () => {});
    c.once("data", (first) => {
      const t = new TLSSocket(bridge(c, first), {
        isServer: true, secureContext: serverContext(proxyBundle),
        SNICallback: (name, cb) => { state.sni.push(name); cb(null, serverContext(proxyBundle)); },
      });
      t.on("error", () => c.destroy());
      t.on("secure", () => { state.tls++; });
      void readHead(t).then(async (head) => {
        const lines = head.split("\r\n");
        state.requests.push([lines[0], lines.some((l) => l.toLowerCase() === AUTH.toLowerCase())]);
        if (!lines[0].startsWith("CONNECT ")) return t.end("HTTP/1.1 400 Bad Request\r\n\r\n");
        t.write("HTTP/1.1 200 Connection established\r\n\r\n");
        if (lines[0].split(" ")[1].endsWith(":443")) {
          t.once("data", () => { state.siteHello = true; });
          const site = new TLSSocket(bridge(t), { isServer: true, secureContext: serverContext(siteBundle) });
          site.on("secure", () => { state.siteSecure = true; });
          site.on("error", () => t.destroy());
          return;
        }
        const inner = await readHead(t);
        state.requests.push([inner.split("\r\n")[0], null]);
        const body = JSON.stringify(GEO);
        t.end(`HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: ${Buffer.byteLength(body)}\r\nConnection: close\r\n\r\n${body}`);
      });
    });
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  return { state, proxy: parseProxy(`http://u:p@127.0.0.1:${server.address().port}`), close: () => server.close() };
}

let dir;
let sticky;
const savedEnv = process.env[PROXY_TLS_ROOTS_ENV];
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "shardx-route-"));
  sticky = join(dir, "proxy_tls_sticky.json");
  process.env[PROXY_TLS_ROOTS_ENV] = `${FIX}roots.pem`;
});
afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
  if (savedEnv === undefined) delete process.env[PROXY_TLS_ROOTS_ENV];
  else process.env[PROXY_TLS_ROOTS_ENV] = savedEnv;
});

test("TLS turns the route into an https proxy", () => {
  const r = proxyViaTls(parseProxy("http://u:p@10.0.0.1:8080"), "/x/s.json");
  assert.deepEqual([r.scheme, r.tlsStickyPath], ["https", "/x/s.json"]);
  assert.equal(proxyToArg(r), "https://u:p@10.0.0.1:8080");
});

test("geo goes to the proxy over TLS, with the login, no SNI for an IP", async () => {
  const f = await fakeTlsProxy();
  try {
    const g = await geoCheckVia(proxyViaTls(f.proxy, sticky));
    assert.deepEqual([g.ip, g.countryCode, g.timezone], ["203.0.113.77", "NL", "Europe/Amsterdam"]);
    assert.deepEqual(f.state.requests[0], ["CONNECT ip-api.com:80 HTTP/1.1", true]);
    assert.match(f.state.requests[1][0], /^GET \/json\//);
    assert.equal(f.state.tls, 1);
    assert.deepEqual(f.state.sni, []);
    assert.deepEqual(readProxyTlsSticky(sticky), { primaryDistrusted: false, minGeneration: 1 });
  } finally { f.close(); }
});

test("a refused proxy certificate sends nothing; the floor holds for these requests too", async () => {
  let f = await fakeTlsProxy("a_g1_other_ip");
  try {
    await assert.rejects(geoCheckVia(proxyViaTls(f.proxy, sticky)));
    assert.deepEqual(f.state.requests, []);
  } finally { f.close(); }
  writeProxyTlsSticky(sticky, { primaryDistrusted: false, minGeneration: 2 });
  f = await fakeTlsProxy();
  try {
    await assert.rejects(geoCheckVia(proxyViaTls(f.proxy, sticky)), (e) => /older than 2/.test(String(e?.cause?.message ?? e?.message)) || assert.fail(String(e?.cause ?? e)));
    assert.deepEqual(f.state.requests, []);
  } finally { f.close(); }
});

test("Widevine goes through the TLS proxy, and Google keeps the public roots", async () => {
  const f = await fakeTlsProxy();
  try {
    await assert.rejects(fetchWidevine(proxyViaTls(f.proxy, sticky), "158.0.8127.36", undefined, join(dir, "cdm"), false),
      // The ShardX chain is fine for the proxy and nothing for Google's name.
      (e) => /unable to get local issuer certificate/.test(e.message) || assert.fail(e.message));
    assert.deepEqual(f.state.requests[0], ["CONNECT update.googleapis.com:443 HTTP/1.1", true]);
    assert.deepEqual([f.state.siteHello, f.state.siteSecure], [true, false]);
  } finally { f.close(); }
});

const live = process.env.SHARDX_TEST_TLS_ROUTE_PROXY;
test("live: geo and Widevine through the proxy over TLS", { skip: !live && "needs SHARDX_TEST_TLS_ROUTE_PROXY=host:port:user:pass" }, async () => {
  if (savedEnv === undefined) delete process.env[PROXY_TLS_ROOTS_ENV];
  else process.env[PROXY_TLS_ROOTS_ENV] = savedEnv;
  const [host, port, user, ...pass] = live.split(":");
  const route = proxyViaTls({ scheme: "http", host, port: Number(port), username: user, password: pass.join(":") }, sticky);
  const g = await geoCheckVia(route);
  console.error(`live geo over TLS: ${g.countryCode} ${g.timezone} via ${g.provider}`);
  assert.ok(g.ip);
  assert.ok(readProxyTlsSticky(sticky).minGeneration >= 1);
  const v = await fetchWidevine(route, "158.0.8127.36", undefined, join(dir, "cdm"), false);
  console.error(`live Widevine over TLS: ${v}`);
  assert.ok(v);
  assert.ok(cdmVersionOf(join(dir, "cdm")));
});
