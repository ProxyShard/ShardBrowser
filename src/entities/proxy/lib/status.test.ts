// node --test: the UDP badge of a proxy's last test (`npm run test:unit`).
import { test } from "node:test";
import assert from "node:assert/strict";
import { udpIpv6Only } from "./status.ts";

test("#179: a relay that carries IPv6 only says so", () => {
  assert.equal(udpIpv6Only({ udp_ms: 80, udp_families: ["ipv6"] }), true);
  assert.equal(udpIpv6Only({ udp_ms: 80, udp_families: ["ipv4", "ipv6"] }), false);
  assert.equal(udpIpv6Only({ udp_ms: 80, udp_families: ["ipv4"] }), false);
  assert.equal(udpIpv6Only({ udp_ms: null, udp_families: [] }), false);
});

test("a result from before #179 has no families and stands for IPv4", () => {
  assert.equal(udpIpv6Only({ udp_ms: 80 }), false);
  assert.equal(udpIpv6Only({ udp_ms: 80, udp_families: [] }), false);
});
