import assert from "node:assert/strict";
import test from "node:test";
import { isSubscriptionUrlLine, splitBulkInput } from "./subscriptionUrl.ts";

test("recognizes subscription URLs including query params and explicit port with path", () => {
  assert.equal(isSubscriptionUrlLine("https://provider.example/sub/token123"), true);
  assert.equal(isSubscriptionUrlLine("https://provider.example/sub?token=abc&flag=1"), true);
  assert.equal(isSubscriptionUrlLine("http://127.0.0.1:8080/sub/feed"), true);
  assert.equal(isSubscriptionUrlLine("https://provider.example"), true);
});

test("rejects proxy endpoints, auth URLs, vless/socks5 URIs, comments, and base64", () => {
  assert.equal(isSubscriptionUrlLine("http://user:pass@198.51.100.7:8080"), false);
  assert.equal(isSubscriptionUrlLine("http://198.51.100.7:8080"), false);
  assert.equal(isSubscriptionUrlLine("https://192.0.2.66:443/"), false);
  assert.equal(isSubscriptionUrlLine("socks5://user:pass@host:1080"), false);
  assert.equal(isSubscriptionUrlLine("vless://uuid@host:443?security=reality#node"), false);
  assert.equal(isSubscriptionUrlLine("# https://provider.example/sub"), false);
  assert.equal(isSubscriptionUrlLine("198.51.100.7:8080:user:pass"), false);
});

test("splitBulkInput separates single, multiple, mixed, and base64 inputs cleanly", () => {
  const single = splitBulkInput("  https://provider.example/feed/1  ");
  assert.deepEqual(single.subscriptionUrls, ["https://provider.example/feed/1"]);
  assert.equal(single.proxyText, "");

  const multi = splitBulkInput(
    "https://a.example/sub\nhttps://a.example/sub\nhttps://b.example/sub?x=1",
  );
  assert.deepEqual(multi.subscriptionUrls, [
    "https://a.example/sub",
    "https://b.example/sub?x=1",
  ]);
  assert.equal(multi.proxyText, "");

  const mixed = splitBulkInput(
    "https://a.example/sub\nvless://11111111-1111-4111-8111-111111111111@host:443#nl\n198.51.100.7:8080",
  );
  assert.deepEqual(mixed.subscriptionUrls, ["https://a.example/sub"]);
  assert.equal(
    mixed.proxyText,
    "vless://11111111-1111-4111-8111-111111111111@host:443#nl\n198.51.100.7:8080",
  );

  const b64 = splitBulkInput("dmxlc3M6Ly91dWlkQGhvc3Q6NDQz");
  assert.deepEqual(b64.subscriptionUrls, []);
  assert.equal(b64.proxyText, "dmxlc3M6Ly91dWlkQGhvc3Q6NDQz");
});
