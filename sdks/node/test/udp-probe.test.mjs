// #179: the UDP probe asks the relay for IPv4 and IPv6 STUN; a fake relay on loopback answers itself.
import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:net";
import { createSocket } from "node:dgram";
import { probeUdp, probeUdpReach } from "../dist/proxy.js";

const MAGIC = Buffer.from([0x21, 0x12, 0xa4, 0x42]);

/** A SOCKS5 proxy whose relay sits at 127.0.0.1 whatever it carries; with no family it answers junk. */
async function fakeUdpProxy(v4, v6) {
  const relay = createSocket("udp4");
  await new Promise((r) => relay.bind(0, "127.0.0.1", r));
  relay.on("message", (d, from) => {
    const head = d[3] === 0x01 ? 10 : d[3] === 0x04 ? 22 : -1;
    assert.ok(head > 0, "the probe names its STUN server by address");
    const carried = d[3] === 0x01 ? v4 : v6;
    if (!carried && (v4 || v6)) return;
    const txn = carried ? d.subarray(head + 8, head + 20) : Buffer.alloc(12);
    relay.send(Buffer.concat([d.subarray(0, head), Buffer.from([0x01, 0x01, 0, 0]), MAGIC, txn]), from.port, from.address);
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
  const close = () => { server.close(); relay.close(); };
  return { proxy: { scheme: "socks5", host: "127.0.0.1", port: server.address().port }, close };
}

async function reach(v4, v6, both = true) {
  const f = await fakeUdpProxy(v4, v6);
  try { return await probeUdpReach(f.proxy, 3000, both); } finally { f.close(); }
}

test("an IPv4-only relay keeps QUIC and WebRTC", async () => {
  const r = await reach(true, false);
  assert.deepEqual(r.families, ["ipv4"]);
  assert.ok(r.quic && r.webrtc);
});

test("an IPv6-only relay at an IPv4 address: QUIC on, WebRTC on TCP", async () => {
  const r = await reach(false, true);
  assert.deepEqual(r.families, ["ipv6"]);
  assert.ok(r.quic && !r.webrtc);
  assert.equal(r.ms, r.v6Ms);
  const f = await fakeUdpProxy(false, true);
  try { assert.notEqual(await probeUdp(f.proxy, 3000), null, "probeUdp counts either family"); } finally { f.close(); }
});

test("a relay that carries neither family, answering junk, is no UDP", async () => {
  const r = await reach(false, false);
  assert.deepEqual(r.families, []);
  assert.ok(!r.quic && !r.webrtc);
});
