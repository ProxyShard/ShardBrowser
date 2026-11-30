import { test } from "node:test";
import assert from "node:assert/strict";
import {
  emptyVlessConfig,
  formatVlessUri,
  normalizeVlessConfig,
  parseVlessUri,
  sameVlessConfig,
  vlessSummaryTags,
} from "./vless.ts";

test("parses REALITY Vision URI and preserves literal + in base64 keys", () => {
  const uri =
    "vless://11111111-2222-3333-4444-555555555555@edge.example.com:443?encryption=none&flow=xtls-rprx-vision&security=reality&sni=www.microsoft.com&fp=chrome&pbk=abc+def/ghi=&sid=6ba85179e30d4fc2&spx=/#%F0%9F%87%A9%F0%9F%87%AA%20Frankfurt";
  const parsed = parseVlessUri(uri);
  assert.ok(parsed);
  assert.equal(parsed.kind, "vless");
  assert.equal(parsed.host, "edge.example.com");
  assert.equal(parsed.port, 443);
  assert.equal(parsed.username, "11111111-2222-3333-4444-555555555555");
  assert.equal(parsed.name, "🇩🇪 Frankfurt");
  assert.equal(parsed.vless?.security, "reality");
  assert.equal(parsed.vless?.network, "tcp");
  assert.equal(parsed.vless?.flow, "xtls-rprx-vision");
  assert.equal(parsed.vless?.sni, "www.microsoft.com");
  assert.equal(parsed.vless?.public_key, "abc+def/ghi=");
  assert.equal(parsed.vless?.short_id, "6ba85179e30d4fc2");
});

test("parses IPv6 host, splithttp/raw aliases, and XHTTP/gRPC/WS fields", () => {
  const parsed = parseVlessUri(
    "vless://uuid-1@[2001:db8::1]:8443?security=tls&type=splithttp&host=cdn.example.com&path=/xhttp&mode=packet-up&alpn=h2,http/1.1&allowInsecure=1#IPv6%20XHTTP",
  );
  assert.ok(parsed);
  assert.equal(parsed.host, "2001:db8::1");
  assert.equal(parsed.port, 8443);
  assert.equal(parsed.vless?.network, "xhttp");
  assert.equal(parsed.vless?.security, "tls");
  assert.equal(parsed.vless?.host, "cdn.example.com");
  assert.equal(parsed.vless?.path, "/xhttp");
  assert.equal(parsed.vless?.mode, "packet-up");
  assert.equal(parsed.vless?.allow_insecure, true);

  const formatted = formatVlessUri({
    name: parsed.name,
    host: parsed.host,
    port: parsed.port,
    username: parsed.username,
    vless: parsed.vless,
  });
  assert.match(formatted, /@\[2001:db8::1\]:8443\?/);
  const reparsed = parseVlessUri(formatted);
  assert.ok(reparsed);
  assert.equal(sameVlessConfig(parsed.vless, reparsed.vless), true);
});

test("compares normalized configs accurately", () => {
  const a = normalizeVlessConfig({ ...emptyVlessConfig(), network: "raw", security: "" });
  const b = normalizeVlessConfig({ network: "tcp", security: "none" });
  assert.equal(sameVlessConfig(a, b), true);
  assert.deepEqual(vlessSummaryTags({ security: "reality", network: "xhttp", flow: "xtls-rprx-vision" }), [
    "REALITY",
    "XHTTP",
    "Vision",
  ]);
});
