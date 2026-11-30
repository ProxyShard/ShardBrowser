import type { ProxyEntry, VlessConfig } from "../model/types";

export type VlessOption = {
  value: string;
  label?: string;
};

export const VLESS_NETWORKS: readonly VlessOption[] = [
  { value: "tcp", label: "TCP" },
  { value: "ws", label: "WebSocket" },
  { value: "grpc", label: "gRPC" },
  { value: "xhttp", label: "XHTTP" },
  { value: "httpupgrade", label: "HTTPUpgrade" },
  { value: "kcp", label: "mKCP" },
  { value: "http", label: "HTTP/2" },
];

export const VLESS_SECURITIES: readonly VlessOption[] = [
  { value: "none" },
  { value: "tls", label: "TLS" },
  { value: "reality", label: "REALITY" },
];

export const VLESS_FLOWS: readonly VlessOption[] = [
  { value: "" },
  { value: "xtls-rprx-vision", label: "xtls-rprx-vision" },
  { value: "xtls-rprx-vision-udp443", label: "xtls-rprx-vision-udp443" },
];

export const VLESS_FINGERPRINTS: readonly VlessOption[] = [
  { value: "" },
  { value: "chrome", label: "Chrome" },
  { value: "firefox", label: "Firefox" },
  { value: "safari", label: "Safari" },
  { value: "ios", label: "iOS" },
  { value: "android", label: "Android" },
  { value: "edge", label: "Edge" },
  { value: "360", label: "360" },
  { value: "qq", label: "QQ" },
  { value: "random" },
  { value: "randomized" },
];

export function emptyVlessConfig(): VlessConfig {
  return {
    encryption: "none",
    flow: "",
    network: "tcp",
    security: "none",
    sni: "",
    fingerprint: "",
    public_key: "",
    short_id: "",
    spider_x: "",
    pqv: "",
    alpn: "",
    allow_insecure: false,
    pinned_peer_cert_sha256: "",
    verify_peer_cert_by_name: "",
    host: "",
    path: "",
    service_name: "",
    authority: "",
    mode: "",
    header_type: "",
    seed: "",
    extra: "",
  };
}

function normNetwork(raw?: string): string {
  const s = (raw ?? "").trim().toLowerCase();
  if (!s || s === "raw") return "tcp";
  if (s === "splithttp") return "xhttp";
  if (s === "h2") return "http";
  return s;
}

function normSecurity(raw?: string): string {
  const s = (raw ?? "").trim().toLowerCase();
  if (!s) return "none";
  if (s === "xtls") return "tls";
  return s;
}

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function isValidUuid(raw?: string | null): boolean {
  return UUID_RE.test((raw ?? "").trim());
}

const commaTrim = (raw?: string): string =>
  (raw ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
    .join(",");

export function normalizeVlessConfig(raw?: Partial<VlessConfig> | null): VlessConfig {
  const enc = (raw?.encryption ?? "").trim();
  const v: VlessConfig = {
    encryption: !enc || enc.toLowerCase() === "none" ? "none" : enc,
    flow: (raw?.flow ?? "").trim(),
    network: normNetwork(raw?.network),
    security: normSecurity(raw?.security),
    sni: (raw?.sni ?? "").trim(),
    fingerprint: (raw?.fingerprint ?? "").trim().toLowerCase(),
    public_key: (raw?.public_key ?? "").trim(),
    short_id: (raw?.short_id ?? "").trim().toLowerCase(),
    spider_x: (raw?.spider_x ?? "").trim(),
    pqv: (raw?.pqv ?? "").trim(),
    alpn: commaTrim(raw?.alpn),
    allow_insecure: Boolean(raw?.allow_insecure),
    pinned_peer_cert_sha256: commaTrim(raw?.pinned_peer_cert_sha256),
    verify_peer_cert_by_name: commaTrim(raw?.verify_peer_cert_by_name),
    host: (raw?.host ?? "").trim(),
    path: (raw?.path ?? "").trim(),
    service_name: (raw?.service_name ?? "").trim(),
    authority: (raw?.authority ?? "").trim(),
    mode: (raw?.mode ?? "").trim().toLowerCase(),
    header_type: (raw?.header_type ?? "").trim().toLowerCase(),
    seed: (raw?.seed ?? "").trim(),
    extra: (raw?.extra ?? "").trim(),
  };
  return v;
}

const VLESS_KEYS: (keyof VlessConfig)[] = [
  "encryption",
  "flow",
  "network",
  "security",
  "sni",
  "fingerprint",
  "public_key",
  "short_id",
  "spider_x",
  "pqv",
  "alpn",
  "allow_insecure",
  "pinned_peer_cert_sha256",
  "verify_peer_cert_by_name",
  "host",
  "path",
  "service_name",
  "authority",
  "mode",
  "header_type",
  "seed",
  "extra",
];

export function sameVlessConfig(a?: Partial<VlessConfig> | null, b?: Partial<VlessConfig> | null): boolean {
  const na = normalizeVlessConfig(a);
  const nb = normalizeVlessConfig(b);
  return VLESS_KEYS.every((k) => na[k] === nb[k]);
}

function decodePctKeepPlus(raw: string): string {
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw;
  }
}

/** Parse `vless://uuid@host:port?query#name` (preserving `+` in base64 keys). */
export function parseVlessUri(rawLine: string): Omit<ProxyEntry, "id"> | null {
  const s = rawLine.trim();
  if (!/^vless:\/\//i.test(s)) return null;
  let rest = s.slice("vless://".length);

  let name = "";
  const hashIdx = rest.indexOf("#");
  if (hashIdx >= 0) {
    name = decodePctKeepPlus(rest.slice(hashIdx + 1)).trim();
    rest = rest.slice(0, hashIdx);
  }

  let query = "";
  const qIdx = rest.indexOf("?");
  if (qIdx >= 0) {
    query = rest.slice(qIdx + 1);
    rest = rest.slice(0, qIdx);
  }

  // Authority may include trailing `/` before `?`
  rest = rest.replace(/\/+$/, "");
  const atIdx = rest.lastIndexOf("@");
  if (atIdx < 0) return null;
  const uuid = decodePctKeepPlus(rest.slice(0, atIdx)).trim();
  const hostPort = rest.slice(atIdx + 1).trim();
  if (!uuid || !hostPort) return null;

  let host = "";
  let portStr = "";
  if (hostPort.startsWith("[")) {
    const closeIdx = hostPort.indexOf("]");
    if (closeIdx < 0) return null;
    host = hostPort.slice(1, closeIdx).trim();
    const after = hostPort.slice(closeIdx + 1);
    if (!after.startsWith(":")) return null;
    portStr = after.slice(1);
  } else {
    const colonIdx = hostPort.lastIndexOf(":");
    if (colonIdx < 0) return null;
    host = hostPort.slice(0, colonIdx).trim();
    portStr = hostPort.slice(colonIdx + 1);
  }

  const trimmedPort = portStr.trim();
  if (!/^\d{1,5}$/.test(trimmedPort)) return null;
  const port = Number(trimmedPort);
  if (!host || /\s/.test(host) || !Number.isInteger(port) || port < 1 || port > 65535) return null;

  const cfg = emptyVlessConfig();
  let edVal = "";
  if (query) {
    for (const part of query.split("&")) {
      if (!part) continue;
      const eqIdx = part.indexOf("=");
      const k = (eqIdx >= 0 ? decodePctKeepPlus(part.slice(0, eqIdx)) : decodePctKeepPlus(part)).trim();
      const v = (eqIdx >= 0 ? decodePctKeepPlus(part.slice(eqIdx + 1)) : "").trim();
      switch (k.toLowerCase()) {
        case "encryption":
          cfg.encryption = v || "none";
          break;
        case "flow":
          cfg.flow = v;
          break;
        case "type":
        case "net":
        case "method":
          cfg.network = normNetwork(v);
          break;
        case "security":
          cfg.security = normSecurity(v);
          break;
        case "sni":
        case "peer":
          cfg.sni = v;
          break;
        case "fp":
          cfg.fingerprint = v;
          break;
        case "pbk":
          cfg.public_key = v;
          break;
        case "sid":
          cfg.short_id = v;
          break;
        case "spx":
          cfg.spider_x = v;
          break;
        case "pqv":
          cfg.pqv = v;
          break;
        case "alpn":
          cfg.alpn = v;
          break;
        case "allowinsecure":
        case "insecure":
          cfg.allow_insecure = v === "1" || v.toLowerCase() === "true" || v.toLowerCase() === "yes";
          break;
        case "pcs":
        case "pinnedpeercertsha256":
          cfg.pinned_peer_cert_sha256 = v;
          break;
        case "vcn":
        case "verifypeercertbyname":
          cfg.verify_peer_cert_by_name = v;
          break;
        case "ed":
          edVal = v;
          break;
        case "host":
          cfg.host = v;
          break;
        case "path":
          cfg.path = v;
          break;
        case "servicename":
          cfg.service_name = v;
          break;
        case "authority":
          cfg.authority = v;
          break;
        case "mode":
          cfg.mode = v;
          break;
        case "headertype":
          cfg.header_type = v;
          break;
        case "seed":
          cfg.seed = v;
          break;
        case "extra":
          cfg.extra = v;
          break;
      }
    }
  }
  if (edVal && /^\d+$/.test(edVal)) {
    const base = (cfg.path ?? "").trim() || "/";
    if (!base.includes("ed=")) {
      cfg.path = `${base}${base.includes("?") ? "&" : "?"}ed=${edVal}`;
    }
  }

  return {
    name,
    kind: "vless",
    host,
    port,
    username: uuid,
    password: "",
    country: "",
    notes: "",
    vless: normalizeVlessConfig(cfg),
  };
}

/** Format a `ProxyEntry` back into a `vless://uuid@host:port?...#name` share link. */
export function formatVlessUri(
  proxy: Pick<ProxyEntry, "name" | "host" | "port" | "username" | "vless">,
): string {
  const cfg = normalizeVlessConfig(proxy.vless);
  const host = proxy.host.includes(":") && !proxy.host.startsWith("[") ? `[${proxy.host}]` : proxy.host;
  const params: [string, string][] = [
    ["encryption", cfg.encryption || "none"],
    ["security", cfg.security || "none"],
    ["type", cfg.network || "tcp"],
  ];
  const push = (k: string, val?: string) => {
    const trimmed = val?.trim();
    if (trimmed) params.push([k, trimmed]);
  };
  push("flow", cfg.flow);
  push("sni", cfg.sni);
  push("fp", cfg.fingerprint);
  push("pbk", cfg.public_key);
  push("sid", cfg.short_id);
  push("spx", cfg.spider_x);
  push("pqv", cfg.pqv);
  push("alpn", cfg.alpn);
  if (cfg.allow_insecure) params.push(["allowInsecure", "1"]);
  push("pcs", cfg.pinned_peer_cert_sha256);
  push("vcn", cfg.verify_peer_cert_by_name);
  push("host", cfg.host);
  push("path", cfg.path);
  push("serviceName", cfg.service_name);
  push("authority", cfg.authority);
  push("mode", cfg.mode);
  push("headerType", cfg.header_type);
  push("seed", cfg.seed);
  push("extra", cfg.extra);

  const qs = params.map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`).join("&");
  const base = `vless://${encodeURIComponent(proxy.username)}@${host}:${proxy.port}?${qs}`;
  const trimmedName = proxy.name.trim();
  return trimmedName && trimmedName !== `${proxy.host}:${proxy.port}` ? `${base}#${encodeURIComponent(trimmedName)}` : base;
}

export function vlessSummaryTags(
  vless?: Partial<VlessConfig> | null,
  labels?: { plain?: string; vision?: string },
): string[] {
  const cfg = normalizeVlessConfig(vless);
  const tags: string[] = [];
  if (cfg.security === "reality") tags.push("REALITY");
  else if (cfg.security === "tls") tags.push("TLS");
  else tags.push(labels?.plain ?? "Plain");

  const net = cfg.network ?? "tcp";
  const netLabel = VLESS_NETWORKS.find((n) => n.value === net)?.label ?? net.toUpperCase();
  tags.push(netLabel);
  if (cfg.flow) tags.push(cfg.flow.includes("vision") ? (labels?.vision ?? "Vision") : cfg.flow);
  return tags;
}
