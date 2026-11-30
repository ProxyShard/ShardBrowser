/** Returns true when a single trimmed line is a proxy subscription URL (rather than an HTTP/HTTPS proxy endpoint). */
export function isSubscriptionUrlLine(line: string): boolean {
  const trimmed = line.trim();
  if (!trimmed || trimmed.startsWith("#") || /\s/.test(trimmed)) return false;
  if (!/^https?:\/\/\S+$/i.test(trimmed)) return false;
  let u: URL;
  try {
    u = new URL(trimmed);
  } catch {
    return false;
  }
  if (!u.hostname) return false;
  // HTTP/HTTPS proxies with embedded credentials: http://user:pass@host:port
  if (u.username || u.password) return false;
  // Bare host:port without path/query (e.g. http://198.51.100.7:8080 or https://192.0.2.66:443)
  // Note: WHATWG URL clears default ports (:80 / :443) in `u.port`, so inspect the raw authority.
  const authority = trimmed.replace(/^https?:\/\//i, "").split(/[/?#]/)[0] ?? "";
  const hasExplicitPort = /:\d+$/.test(authority);
  if ((u.pathname === "" || u.pathname === "/") && !u.search && hasExplicitPort) return false;
  return true;
}

/** Splits pasted text into deduplicated subscription URLs and remaining proxy lines. */
export function splitBulkInput(text: string): { subscriptionUrls: string[]; proxyText: string } {
  const trimmed = text.trim();
  if (!trimmed || !trimmed.includes("://")) {
    return { subscriptionUrls: [], proxyText: text };
  }
  const seen = new Set<string>();
  const subscriptionUrls: string[] = [];
  const proxyLines: string[] = [];
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (isSubscriptionUrlLine(line)) {
      if (!seen.has(line)) {
        seen.add(line);
        subscriptionUrls.push(line);
      }
    } else if (line.length > 0) {
      proxyLines.push(raw);
    }
  }
  return {
    subscriptionUrls,
    proxyText: proxyLines.join("\n"),
  };
}
