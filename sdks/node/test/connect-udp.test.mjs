// UDP through an HTTP proxy: bound UDP (draft-ietf-masque-connect-udp-listen-16), the request and
// the capsules; a fake proxy on loopback.
// Live, against a real proxy: SHARDX_TEST_HTTP_PROXY=host:port:user:pass node --test test/connect-udp.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  assignCapsule, bindAnswer, bindOpened, bindRequest, capsule, datagramCapsule, getVarint, putVarint, takeCapsules,
} from "../dist/connectUdp.js";
import { parseProxy, probeUdpReach } from "../dist/proxy.js";
import { PUBLIC, fakeBindProxy } from "./fake-bind-proxy.mjs";

const entry = (username, password, host = "127.0.0.1", port = 1) => ({ scheme: "http", host, port, username, password });

test("the bind request asks for any target, with the login as Basic", () => {
  const req = bindRequest(entry("u", "p"));
  assert.ok(req.startsWith("GET /.well-known/masque/udp/%2A/%2A/ HTTP/1.1\r\nHost: 127.0.0.1:1\r\n"), req);
  for (const h of ["Connection: Upgrade", "Upgrade: connect-udp", "Capsule-Protocol: ?1", "Connect-UDP-Bind: ?1",
    "Proxy-Authorization: Basic dTpw"]) {
    assert.ok(req.includes(`${h}\r\n`), h);
  }
  assert.ok(req.endsWith("\r\n\r\n"));
  assert.ok(!bindRequest(entry()).includes("Proxy-Authorization"));
});

test("an IPv6 proxy goes in brackets, as URL parsing leaves it or not", () => {
  assert.ok(bindRequest(entry(undefined, undefined, "2001:db8::1", 8080)).includes("\r\nHost: [2001:db8::1]:8080\r\n"));
  assert.ok(bindRequest(parseProxy("http://[2001:db8::1]:8080")).includes("\r\nHost: [2001:db8::1]:8080\r\n"));
});

test("ASSIGN carries the family, the address and the port; a datagram only its context and payload", () => {
  assert.deepEqual(assignCapsule(2, "74.125.250.129", 19302), Buffer.from([0x11, 8, 2, 4, 74, 125, 250, 129, 0x4b, 0x66]));
  const v6 = assignCapsule(4, "2001:db8::1", 3478);
  assert.deepEqual(v6.subarray(0, 4), Buffer.from([0x11, 20, 4, 6]));
  assert.deepEqual(v6.subarray(4, 20), Buffer.from("20010db8000000000000000000000001", "hex"));
  assert.equal(v6.readUInt16BE(20), 3478);
  assert.deepEqual(datagramCapsule(2, Buffer.from("ping")), Buffer.from([0, 5, 2, ...Buffer.from("ping")]));
});

test("capsules round-trip with their context, unknown ones pass by, a cut one waits", () => {
  const big = Buffer.alloc(300, 7);
  const tail = datagramCapsule(2, Buffer.from("cut"));
  const buf = Buffer.concat([Buffer.from([0x2a, 3, 0x78, 0x79, 0x7a]), capsule(0x12, Buffer.from([2])),
    datagramCapsule(2, Buffer.from("ping")), datagramCapsule(4, big), capsule(0x13, Buffer.from([4])), tail.subarray(0, 3)]);
  let { capsules, rest } = takeCapsules(buf);
  assert.deepEqual(capsules.map((c) => [c.kind, c.ctx, c.body.toString("hex")]), [
    [0x2a, -1, Buffer.from("xyz").toString("hex")], [0x12, 2, ""], [0, 2, Buffer.from("ping").toString("hex")],
    [0, 4, big.toString("hex")], [0x13, 4, ""],
  ]);
  assert.deepEqual(rest, tail.subarray(0, 3));
  ({ capsules, rest } = takeCapsules(Buffer.concat([rest, tail.subarray(3)])));
  assert.deepEqual(capsules.map((c) => c.body.toString()), ["cut"]);
  assert.equal(rest.length, 0);
});

test("varints of every length", () => {
  for (const v of [0, 63, 64, 16383, 16384, 2 ** 30 - 1, 2 ** 30]) {
    const enc = putVarint(v);
    assert.deepEqual(getVarint(enc, 0), [v, enc.length]);
  }
  assert.equal(getVarint(Buffer.from([0x40]), 0), null);
});

test("a 101 needs Connect-UDP-Bind and gives the public address; anything else says why", () => {
  assert.equal(bindAnswer(Buffer.from("HTTP/1.1 101 Switching Protocols\r\nUpgrade: conn")), null, "head not complete yet");
  const a = bindAnswer(Buffer.concat([
    Buffer.from('HTTP/1.1 101 Switching Protocols\r\nConnect-UDP-Bind: ?1\r\nProxy-Public-Address: "198.51.100.4:5000"\r\n\r\n'),
    Buffer.from([0x12, 1, 2]),
  ]));
  assert.equal(a.status, 101);
  assert.deepEqual(a.rest, Buffer.from([0x12, 1, 2]));
  assert.equal(bindOpened(a), "198.51.100.4:5000");
  for (const [reply, want] of [
    ["HTTP/1.1 101 Switching Protocols\r\nUpgrade: connect-udp\r\n\r\n", /101 without Connect-UDP-Bind/],
    ["HTTP/1.1 101 Switching Protocols\r\nConnect-UDP-Bind: ?0\r\n\r\n", /101 without Connect-UDP-Bind/],
    ["HTTP/1.1 407 Proxy Authentication Required\r\n\r\n", /did not accept the login for UDP \(HTTP 407\)/],
    ["HTTP/1.1 400 Bad Request\r\n\r\n", /does not bind UDP \(HTTP 400\)/],
    ["HTTP/1.1 502 Bad Gateway\r\n\r\n", /answered HTTP 502/],
  ]) {
    assert.throws(() => bindOpened(bindAnswer(Buffer.from(reply))), want);
  }
  assert.throws(() => bindAnswer(Buffer.from("SSH-2.0-OpenSSH\r\n\r\n")), /not HTTP/);
});

test("one tunnel carries both families, in contexts 2 and 4", async () => {
  const f = await fakeBindProxy();
  try {
    const r = await probeUdpReach(parseProxy(f.url()), 3000, true);
    assert.deepEqual(r.families, ["ipv4", "ipv6"], r.error);
    assert.ok(r.quic && r.webrtc && r.error === undefined);
    assert.equal(r.publicAddress, PUBLIC);
    assert.equal(f.state.heads.length, 1);
    assert.equal(f.state.heads[0][0], "GET /.well-known/masque/udp/%2A/%2A/ HTTP/1.1");
    assert.deepEqual(f.state.assigns, [[2, "74.125.250.129", 19302], [4, "2001:4860:4864:5:8000:0:0:1", 19302]]);
  } finally { f.close(); }
});

test("the launch asks IPv4 only", async () => {
  const f = await fakeBindProxy();
  try {
    const r = await probeUdpReach(parseProxy(f.url()), 3000, false);
    assert.deepEqual(r.families, ["ipv4"]);
    assert.deepEqual(f.state.assigns, [[2, "74.125.250.129", 19302]]);
  } finally { f.close(); }
});

test("a closed IPv6 context leaves IPv4", async () => {
  const f = await fakeBindProxy({ v6: false });
  try {
    const r = await probeUdpReach(parseProxy(f.url()), 3000, true);
    assert.deepEqual(r.families, ["ipv4"]);
    assert.ok(r.webrtc);
  } finally { f.close(); }
});

test("a lost datagram is sent once more, the context assigned once", async () => {
  const f = await fakeBindProxy({ drop: 1 });
  try {
    const r = await probeUdpReach(parseProxy(f.url()), 3000, false);
    assert.deepEqual(r.families, ["ipv4"], r.error);
    assert.equal(f.state.datagrams, 2);
    assert.equal(f.state.assigns.length, 1);
  } finally { f.close(); }
});

test("a wrong login is no UDP and says 407", async () => {
  const f = await fakeBindProxy();
  try {
    const r = await probeUdpReach(parseProxy(f.url("x")), 3000, true);
    assert.deepEqual(r.families, []);
    assert.ok(!r.quic && !r.webrtc);
    assert.match(r.error, /HTTP 407/);
  } finally { f.close(); }
});

test("a proxy without bind is no UDP", async () => {
  for (const [opts, want] of [[{ bind: false }, /HTTP 400/], [{ bindHeader: false }, /without Connect-UDP-Bind/]]) {
    const f = await fakeBindProxy(opts);
    try {
      const r = await probeUdpReach(parseProxy(f.url()), 3000, true);
      assert.deepEqual(r.families, []);
      assert.match(r.error, want);
    } finally { f.close(); }
  }
});

test("nothing listening says so", async () => {
  const r = await probeUdpReach(parseProxy("http://127.0.0.1:1"), 2000, true);
  assert.deepEqual(r.families, []);
  assert.match(r.error, /connect/);
});

const live = process.env.SHARDX_TEST_HTTP_PROXY;
test("a live proxy relays STUN", { skip: !live && "needs SHARDX_TEST_HTTP_PROXY=host:port:user:pass" }, async () => {
  const [host, port, user, ...pass] = live.split(":");
  const r = await probeUdpReach(entry(user, pass.join(":"), host, Number(port)), 6000, true);
  console.error(`live bind: v4 ${r.v4Ms} ms, v6 ${r.v6Ms} ms, ${JSON.stringify(r.families)}, public ${r.publicAddress}, ${r.error}`);
  assert.ok(r.webrtc, r.error);
  const bad = await probeUdpReach(entry(user, `${pass.join(":")}x`, host, Number(port)), 6000, false);
  assert.match(bad.error ?? "", /407/);
});
