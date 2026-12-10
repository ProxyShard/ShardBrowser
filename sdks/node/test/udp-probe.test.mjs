// #179: the UDP probe asks the relay for IPv4 and IPv6 STUN; a fake relay on loopback answers itself.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:net";
import { createSocket } from "node:dgram";
import { probeUdp, probeUdpReach, stunSuccessTxns } from "../dist/proxy.js";

const MAGIC = Buffer.from([0x21, 0x12, 0xa4, 0x42]);
const ATTR = Buffer.from([0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0x2f, 0x84, 0xe1, 0x12, 0xa6, 0x43]);

/** A SOCKS5 proxy whose relay sits at 127.0.0.1 whatever it carries; with no family it answers junk.
 *  `v4`/`v6`: ms before that family's answer, null for silence. `odd`: a wrapper of its own (RSV,
 *  FRAG, a v4-mapped ATYP 4, bytes behind); `bare`: no SOCKS5 header; `v6Kills`: an IPv6 datagram
 *  tears the association down (#226). */
async function fakeRelay({ v4 = null, v6 = null, odd = false, bare = false, v6Kills = false } = {}) {
  const relay = createSocket("udp4");
  await new Promise((r) => relay.bind(0, "127.0.0.1", r));
  let dead = false;
  const order = [];
  relay.on("message", (d, from) => {
    const head = d[3] === 0x01 ? 10 : d[3] === 0x04 ? 22 : -1;
    assert.ok(head > 0, "the probe names its STUN server by address");
    order.push(d[3] === 0x01 ? "v4" : "v6");
    if (d[3] === 0x04 && v6Kills) dead = true;
    const junk = v4 === null && v6 === null;
    const delay = junk ? 0 : d[3] === 0x01 ? v4 : v6;
    if (delay === null) return;
    const txn = junk ? Buffer.alloc(12) : d.subarray(head + 8, head + 20);
    const answer = Buffer.concat([Buffer.from([0x01, 0x01, 0x00, 0x0c]), MAGIC, txn, ATTR]);
    const mapped = Buffer.from([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 192, 0, 2, 1]);
    const out = bare ? answer
      : odd ? Buffer.concat([Buffer.from([0x12, 0x34, 0x01, 0x04]), mapped, Buffer.from([0x0d, 0x96]), answer, Buffer.alloc(5, 0xee)])
        : Buffer.concat([d.subarray(0, head), answer]);
    setTimeout(() => { if (!dead) relay.send(out, from.port, from.address); }, delay);
  });
  const server = createServer((c) => {
    let step = 0;
    c.on("data", () => {
      if (step++ === 0) return c.write(Buffer.from([0x05, 0x00]));
      const port = Buffer.alloc(2);
      port.writeUInt16BE(relay.address().port);
      c.write(Buffer.concat([Buffer.from([0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1]), port]));
    });
    c.on("error", () => {});
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  const close = () => { dead = true; server.close(); try { relay.close(); } catch { /* closed */ } };
  return { proxy: { scheme: "socks5", host: "127.0.0.1", port: server.address().port }, close, order };
}

async function reachOf(behaviour, both = true, timeoutMs = 3000) {
  const f = await fakeRelay(behaviour);
  try { return await probeUdpReach(f.proxy, timeoutMs, both); } finally { f.close(); }
}

test("an IPv4-only relay keeps QUIC and WebRTC", async () => {
  const r = await reachOf({ v4: 0 });
  assert.deepEqual(r.families, ["ipv4"]);
  assert.ok(r.quic && r.webrtc);
});

test("an IPv6-only relay at an IPv4 address: QUIC on, WebRTC on TCP", async () => {
  const r = await reachOf({ v6: 0 });
  assert.deepEqual(r.families, ["ipv6"]);
  assert.ok(r.quic && !r.webrtc);
  assert.equal(r.ms, r.v6Ms);
  assert.ok(r.v6Ms < 1000, `IPv6's own round trip, not IPv4's wait: ${r.v6Ms}`);
  const f = await fakeRelay({ v6: 0 });
  try { assert.notEqual(await probeUdp(f.proxy, 3000), null, "probeUdp counts either family"); } finally { f.close(); }
});

test("a relay that carries neither family, answering junk, is no UDP", async () => {
  const r = await reachOf({});
  assert.deepEqual(r.families, []);
  assert.ok(!r.quic && !r.webrtc);
});

test("#226: an answer in a wrapper of the relay's own, or in none, still counts", async () => {
  assert.deepEqual((await reachOf({ v4: 0, v6: 0, odd: true })).families, ["ipv4", "ipv6"]);
  assert.ok((await reachOf({ v4: 0, bare: true }, false)).webrtc);
});

test("#226: IPv6 goes out only once IPv4 is decided", async () => {
  // This relay drops the association over an IPv6 datagram: sent together, the IPv4 answer was lost.
  assert.deepEqual((await reachOf({ v4: 150, v6: 0, v6Kills: true })).families, ["ipv4"]);
  assert.ok((await reachOf({ v4: 150, v6: 0, v6Kills: true }, false)).webrtc);
  const f = await fakeRelay({ v4: 0, v6: 0 });
  try {
    await probeUdpReach(f.proxy, 3000, false);
    assert.deepEqual(f.order, ["v4"], "the launch asks nothing of IPv6 when IPv4 answered");
  } finally { f.close(); }
});

test("#226: IPv4 that takes 1–2 s is waited for, however fast IPv6 is", async () => {
  const r = await reachOf({ v4: 1800, v6: 50 }, false, 6000);
  assert.ok(r.webrtc && r.v4Ms >= 1800, JSON.stringify(r));
  assert.deepEqual((await reachOf({ v4: 1800, v6: 50 }, true, 6000)).families, ["ipv4", "ipv6"]);
});

test("#226: the txn-id is found whatever wraps it", () => {
  const txn = Buffer.alloc(12, 7);
  const ok = Buffer.concat([Buffer.from([0, 0, 0, 1, 192, 0, 2, 1, 0x0d, 0x96, 0x01, 0x01, 0, 0]), MAGIC, txn]);
  assert.deepEqual(stunSuccessTxns(ok), [txn.toString("hex")]);
  const odd = Buffer.from(ok);
  odd.set([0xff, 0xff, 0x01, 0x09], 0);
  assert.deepEqual(stunSuccessTxns(odd), [txn.toString("hex")], "RSV, FRAG and ATYP of the relay's own");
  assert.deepEqual(stunSuccessTxns(ok.subarray(10)), [txn.toString("hex")], "no header at all");
  const echo = Buffer.from(ok);
  echo.set([0x00, 0x01], 10);
  assert.deepEqual(stunSuccessTxns(echo), [], "our own request sent back");
  assert.deepEqual(stunSuccessTxns(ok.subarray(0, ok.length - 1)), [], "cut short");
});
