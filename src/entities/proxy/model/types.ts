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
  subscription_id?: string | null;
};

export type ProxySubscription = {
  id: string;
  url: string;
  name: string;
  name_override: boolean;
  auto_update: boolean;
  update_interval_hours: number;
  upload_bytes?: number | null;
  download_bytes?: number | null;
  total_bytes?: number | null;
  expire_at?: number | null;
  web_page_url?: string | null;
  support_url?: string | null;
  announce?: string | null;
  announce_url?: string | null;
  node_count: number;
  skipped_count: number;
  last_updated?: string | null;
  last_error?: string | null;
};

export type SubscriptionSyncResult = {
  subscription: ProxySubscription;
  added: number;
  updated: number;
  removed: number;
  skipped: number;
};

export type SubscriptionUpdatePatch = {
  name?: string;
  url?: string;
  auto_update?: boolean;
  update_interval_hours?: number;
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
