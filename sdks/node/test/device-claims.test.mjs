// #217: a new desktop profile gets its own audio rate, uvpa and rtt; a phone keeps its template's.
import { test } from "node:test";
import assert from "node:assert/strict";
import { randomizeDeviceClaims } from "../dist/randomize.js";

const desktop = (platform, renderer) => ({
  navigator: { platform, user_agent: "Mozilla/5.0" },
  webgl: { unmasked_renderer: renderer },
  audio: { sample_rate: 44100 },
  webauthn: { uvpa: true },
  connection: { effective_type: "4g", rtt_msec: 75, downlink_mbps: 10 },
});

test("a desktop profile varies by its OS", () => {
  const rates = new Set();
  const uvpas = new Set();
  for (let i = 0; i < 400; i++) {
    const cfg = desktop("Windows", "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060)");
    randomizeDeviceClaims(cfg);
    assert.ok([44100, 48000].includes(cfg.audio.sample_rate));
    assert.ok([50, 100, 150].includes(cfg.connection.rtt_msec));
    assert.equal(cfg.connection.downlink_mbps, 10);
    rates.add(cfg.audio.sample_rate);
    uvpas.add(cfg.webauthn.uvpa);
  }
  assert.deepEqual([rates.size, uvpas.size], [2, 2]);
  for (let i = 0; i < 50; i++) {
    const cfg = desktop("Linux", "ANGLE (Intel, Mesa Intel(R) UHD Graphics 630)");
    randomizeDeviceClaims(cfg);
    assert.equal(cfg.webauthn.uvpa, false);
  }
});

test("a phone keeps its template", () => {
  const cfg = {
    navigator: { platform: "Android", user_agent: "Mozilla/5.0 (Linux; Android 14; K) Mobile" },
    client_hints: { mobile: true },
    audio: { sample_rate: 48000 },
    connection: { type: "cellular4g", rtt_msec: 250 },
  };
  const before = structuredClone(cfg);
  randomizeDeviceClaims(cfg);
  assert.deepEqual(cfg, before);
});
