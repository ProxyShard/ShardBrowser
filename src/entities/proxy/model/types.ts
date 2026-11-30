export type ProxyKind = "socks5" | "http" | "https" | "vless";

export interface VlessConfig {
  encryption?: string;
  flow?: string;
  network?: string;
  security?: string;
  sni?: string;
  fingerprint?: string;
  public_key?: string;
  short_id?: string;
  spider_x?: string;
  pqv?: string;
  alpn?: string;
  allow_insecure?: boolean;
  pinned_peer_cert_sha256?: string;
  verify_peer_cert_by_name?: string;
  host?: string;
  path?: string;
  service_name?: string;
  authority?: string;
  mode?: string;
  header_type?: string;
  seed?: string;
  extra?: string;
}

export type ProxyEntry = {
  id: string;
  name: string;
  kind: ProxyKind;
  host: string;
  port: number;
  username: string;
  password: string;
  country: string;
  notes: string;
  vless?: VlessConfig;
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
  country?: string;
  error?: string;
};
