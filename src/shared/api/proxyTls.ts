/// The start stopped to ask about TLS to its proxy, in the backend's words (launch.rs PROXY_TLS_ASK).
/// Kept free of imports, so node tests and the mock read it as it is.

export const PROXY_TLS_ASK = "the proxy works with TLS and without: choose how to start the profile";

/** The backend asks which way to start: with TLS to the proxy or without. */
export const asksProxyTls = (e: unknown): boolean =>
  String(e instanceof Error ? e.message : e).toLowerCase().includes(PROXY_TLS_ASK.toLowerCase());
