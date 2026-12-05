export type ProxyEntry = {
  id: string;
  name: string;
  kind: "socks5" | "http" | "https";
  host: string;
  port: number;
  username: string;
  password: string;
  country: string;
  notes: string;
};

export type ProxyTestSnapshot = {
  first_seen: string;
  last_seen: string;
  ip: string;
  country_code: string;
  country: string;
  region: string;
  city: string;
  isp: string;
  timezone: string;
  latitude: number;
  longitude: number;
  tcp_ms: number | null;
  udp_ms: number | null;
  udp_error: string | null;
  /** #179: what the relay carried; empty on results from before, which tried IPv4 only. */
  udp_families?: ("ipv4" | "ipv6")[];
  /** The check over TLS to the proxy (http, https) passed: its round trip. */
  tls_ms?: number | null;
  /** Why the TLS check failed; null when it passed or was not tried. */
  tls_error?: string | null;
  /** UDP by bind inside TLS, as `udp_ms` / `udp_families` without it. */
  tls_udp_ms?: number | null;
  tls_udp_families?: ("ipv4" | "ipv6")[];
  /** Why this snapshot has no location. */
  geo_error: string | null;
  provider: string;
};

export type BulkRowState = {
  entry: ProxyEntry;
  selected: boolean;
  status: "idle" | "testing" | "ok" | "fail";
  tcp_ms?: number | null;
  udp_ms?: number | null;
  udp_ipv6_only?: boolean;
  /** The TLS check passed. */
  secure?: boolean;
  country?: string;
  error?: string;
};
