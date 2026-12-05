// What the engine binary can do, read from the binary (as the launcher's runtime/caps.rs): an engine
// with `shardx-proxy-tls-floor` checks the ShardX proxy roots, an older one does not. Fake engines
// of every layout in a scratch folder; and what the launch does with an engine without the roots.
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, unlinkSync, rmdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { PROXY_TLS_MARKER, checksProxyRoots, fileContains } from "../dist/engineCaps.js";
import { parseProxy, probeProxy } from "../dist/proxy.js";
import { PROXY_TLS_ROOTS_ENV } from "../dist/proxyTls.js";
import { FIX, fakeBindProxy, serverContext } from "./fake-bind-proxy.mjs";

const code = (marker) => Buffer.concat([Buffer.alloc(4096, 0x5a),
  marker ? PROXY_TLS_MARKER : Buffer.from("shardx-engine:load-extension-past-gates"), Buffer.alloc(512)]);
function write(p, data) { mkdirSync(dirname(p), { recursive: true }); writeFileSync(p, data); return p; }
function scratch() { return mkdtempSync(join(tmpdir(), "shardx-caps-")); }

test("a single-binary engine is read whole; none counts as an older one", () => {
  const d = scratch();
  try {
    assert.equal(checksProxyRoots(write(join(d, "new/chrome"), code(true))), true);
    assert.equal(checksProxyRoots(write(join(d, "old/chrome"), code(false))), false);
    assert.equal(checksProxyRoots(join(d, "none/chrome")), false);
  } finally { rmSync(d, { recursive: true, force: true }); }
});

test("a mac engine is read in its framework, every version, not through Versions/Current", async () => {
  const d = scratch();
  try {
    const app = join(d, "ShardX.app/Contents");
    const stub = write(join(app, "MacOS/ShardX"), code(true)); // the stub itself proves nothing
    const fw = join(app, "Frameworks/ShardX Framework.framework");
    write(join(fw, "Versions/158.0.8127.36/ShardX Framework"), code(false));
    write(join(app, "Frameworks/Other.framework/Versions/A/Other"), code(true));
    assert.equal(checksProxyRoots(stub), false);
    await new Promise((r) => setTimeout(r, 20));
    write(join(fw, "Versions/158.0.8127.36/ShardX Framework"), Buffer.concat([code(true), Buffer.from("tail")]));
    assert.equal(checksProxyRoots(stub), true, "a new framework over the old one is read again");
    write(join(fw, "Versions/157.0.1/ShardX Framework"), code(false));
    assert.equal(checksProxyRoots(stub), false, "a second version without it may be the one in use");
    symlinkSync("158.0.8127.36", join(fw, "Versions/Current"));
    unlinkSync(join(fw, "Versions/157.0.1/ShardX Framework"));
    rmdirSync(join(fw, "Versions/157.0.1"));
    assert.equal(checksProxyRoots(stub), true);
  } finally { rmSync(d, { recursive: true, force: true }); }
});

test("a windows engine is read in chrome.dll beside chrome.exe or in its version folder", () => {
  const d = scratch();
  try {
    let exe = write(join(d, "flat/chrome.exe"), code(false));
    write(join(d, "flat/chrome.dll"), code(true));
    assert.equal(checksProxyRoots(exe), true);
    exe = write(join(d, "versioned/chrome.exe"), code(true));
    write(join(d, "versioned/158.0.8127.36/chrome.dll"), code(false));
    assert.equal(checksProxyRoots(exe), false);
  } finally { rmSync(d, { recursive: true, force: true }); }
});

test("the marker across a read boundary is found", () => {
  const d = scratch();
  try {
    for (let cut = 1; cut < PROXY_TLS_MARKER.length; cut++) {
      const p = write(join(d, `b${cut}`), Buffer.concat([Buffer.alloc(64 - cut, 0x78), PROXY_TLS_MARKER, Buffer.alloc(10, 0x79)]));
      assert.equal(fileContains(p, PROXY_TLS_MARKER, 64), true, String(cut));
    }
    assert.equal(fileContains(write(join(d, "no"), Buffer.alloc(300, 0x78)), PROXY_TLS_MARKER, 64), false);
  } finally { rmSync(d, { recursive: true, force: true }); }
});

test("an engine without the roots: auto and on stay plain and say why; off and https:// as they are", async () => {
  const saved = process.env[PROXY_TLS_ROOTS_ENV];
  process.env[PROXY_TLS_ROOTS_ENV] = `${FIX}roots.pem`;
  const d = scratch();
  const stickyPath = join(d, "proxy_tls_sticky.json");
  try {
    for (const choice of [undefined, true]) {
      const f = await fakeBindProxy({ tls: serverContext("a_g1"), plainToo: true });
      try {
        const r = await probeProxy(parseProxy(f.url()), choice, 3000, { stickyPath, engineTls: false });
        assert.equal(r.tls, false, String(choice));
        assert.equal(f.state.tlsConnections, 0, "no TLS tried for an engine that cannot take it");
        assert.deepEqual(r.udp.families, ["ipv4"], r.udp.error);
        assert.match(r.check.error, /does not check the ShardX proxy roots/);
      } finally { f.close(); }
    }
    let f = await fakeBindProxy({ tls: serverContext("a_g1"), plainToo: true });
    try {
      const r = await probeProxy(parseProxy(f.url()), false, 3000, { stickyPath, engineTls: false });
      assert.deepEqual([r.tls, r.check], [false, null]);
    } finally { f.close(); }
    f = await fakeBindProxy({ tls: serverContext("a_g1") });
    try {
      const r = await probeProxy(parseProxy(f.url("p", "https")), undefined, 3000, { stickyPath, engineTls: false });
      assert.ok(r.tls && r.check.ok, r.check?.error);
    } finally { f.close(); }
  } finally {
    rmSync(d, { recursive: true, force: true });
    if (saved === undefined) delete process.env[PROXY_TLS_ROOTS_ENV]; else process.env[PROXY_TLS_ROOTS_ENV] = saved;
  }
});
