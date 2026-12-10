//! Proxy URL parsing + UDP probe: SOCKS5 UDP_ASSOCIATE, HTTP bound UDP; TLS to an
//! HTTP proxy on the same port (proxy_tls.rs). Mirrors the launcher's pre-launch
//! checks that gate QUIC + WebRTC policy and whether the engine gets `https://`.

use std::net::SocketAddr;
use std::path::Path;

use anyhow::{anyhow, Context, Result};
use url::Url;

use crate::proxy_tls::{TlsSetup, TlsTrust};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyScheme {
    Socks5,
    Http,
    Https,
}

impl ProxyScheme {
    pub fn as_str(self) -> &'static str {
        match self {
            ProxyScheme::Socks5 => "socks5",
            ProxyScheme::Http => "http",
            ProxyScheme::Https => "https",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParsedProxy {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    /// https: proxy_tls_sticky.json for the check of the proxy's certificate (None: the SDK's
    /// data folder). The SDK's own requests through an https proxy (geo, Widevine) use it.
    pub tls_sticky_path: Option<std::path::PathBuf>,
}

impl ParsedProxy {
    /// The same HTTP proxy with TLS on its port (`https://`), as a launch with TLS uses it.
    pub fn via_tls(&self, sticky_path: &Path) -> ParsedProxy {
        let scheme = if self.scheme == ProxyScheme::Http { ProxyScheme::Https } else { self.scheme };
        ParsedProxy { scheme, tls_sticky_path: Some(sticky_path.to_path_buf()), ..self.clone() }
    }

    /// For reqwest through this proxy: an https proxy's certificate gets the same check as its
    /// TLS probe (`proxy_tls::reqwest_tls`); the sites behind it keep the public roots.
    pub(crate) fn tls_for_reqwest(&self, builder: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
        if self.scheme != ProxyScheme::Https {
            return Ok(builder);
        }
        let default = crate::proxy_tls::default_sticky_path();
        let sticky = self.tls_sticky_path.as_deref().unwrap_or(&default);
        Ok(builder.use_preconfigured_tls(crate::proxy_tls::reqwest_tls(&self.host, sticky)?))
    }
}

pub fn parse_proxy(url: &str) -> Result<ParsedProxy> {
    let u = Url::parse(url).with_context(|| format!("bad proxy URL: {url}"))?;
    let scheme = match u.scheme() {
        "socks5" | "socks5h" => ProxyScheme::Socks5,
        "http" => ProxyScheme::Http,
        "https" => ProxyScheme::Https,
        other => return Err(anyhow!("Unsupported proxy scheme: {other}")),
    };
    let host = u.host_str().ok_or_else(|| anyhow!("proxy URL missing host"))?;
    let port = u.port().ok_or_else(|| anyhow!("proxy URL missing port"))?;
    let decode = |s: &str| {
        percent_decode(s)
    };
    Ok(ParsedProxy {
        scheme,
        host: host.to_string(),
        port,
        username: decode(u.username()),
        password: decode(u.password().unwrap_or("")),
        tls_sticky_path: None,
    })
}

/// "%2C" back to ",". Anything that is not a well-formed escape stands as it
/// is, so a password with a per-cent sign in it survives.
///
/// Form decoding was used here, and it reads "&" as the end of a field and
/// "+" as a space — so a password containing either came back cut short or
/// altered. Userinfo is percent-encoded, not form-encoded.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16);
            let lo = (b[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                let byte = (hi * 16 + lo) as u8;
                if byte >= 0x20 {
                    out.push(byte);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// Everything outside the unreserved set, percent-encoded.
///
/// Form encoding writes a space as "+", which is a plus sign to whoever
/// reads the string back, so a password with a space arrived at the proxy
/// wrong. The engine's `--proxy-server` is also a list of rules where ",",
/// ";" and "=" are punctuation, and providers put all three in usernames.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Format as the ShardX engine's `--proxy-server` argument (URL-encoded
/// `user:pass@` when present). Mirrors the launcher's
/// `ProxyEntry::to_proxy_server_arg`.
pub fn proxy_to_arg(p: &ParsedProxy) -> String {
    proxy_to_arg_tls(p, false)
}

/// [`proxy_to_arg`], with `tls`: an HTTP proxy goes as `https://` — TLS to the
/// proxy on the same port, TCP and UDP alike. `https://` is TLS whatever it says.
pub fn proxy_to_arg_tls(p: &ParsedProxy, tls: bool) -> String {
    let scheme = if tls && p.scheme == ProxyScheme::Http { "https" } else { p.scheme.as_str() };
    let host_port = format!("{}:{}", p.host, p.port);
    if p.username.is_empty() && p.password.is_empty() {
        format!("{scheme}://{host_port}")
    } else {
        format!("{scheme}://{}:{}@{host_port}", encode(&p.username), encode(&p.password))
    }
}

/// The engine's switches for TLS to the proxy: the sticky floor in `sticky_path`, and the roots of
/// `SHARDX_PROXY_TLS_ROOTS` (base64 of the file: the engine reads no paths) when set.
pub fn proxy_tls_args(sticky_path: &Path) -> Result<Vec<String>> {
    let mut args = vec![crate::proxy_tls::read_sticky(sticky_path).floor_arg()];
    args.extend(crate::proxy_tls::roots_pem_arg()?);
    Ok(args)
}

/// stun.l.google.com over IPv6, for a resolver that withholds AAAA on a machine without IPv6 (#179).
const STUN_V6_FALLBACK: &str = "[2001:4860:4864:5:8000::1]:19302";
/// stun.l.google.com over IPv4, for a resolver that has not answered in time (#226).
const STUN_V4_FALLBACK: &str = "74.125.250.129:19302";
/// A STUN name not resolved in this long gets its family's literal: a resolver
/// sitting on the AAAA query held every probe up (#226).
const STUN_LOOKUP_CAP: std::time::Duration = std::time::Duration::from_secs(3);

/// The STUN addresses, resolved once per family.
static STUN_V4: std::sync::OnceLock<SocketAddr> = std::sync::OnceLock::new();
static STUN_V6: std::sync::OnceLock<SocketAddr> = std::sync::OnceLock::new();

/// A public STUN server of one family: what the relay is asked to reach.
async fn resolve_stun(v6: bool) -> SocketAddr {
    const HOSTS: &[&str] = &[
        "stun.l.google.com:19302",
        "stun1.l.google.com:19302",
        "stun.cloudflare.com:3478",
    ];
    let cache = if v6 { &STUN_V6 } else { &STUN_V4 };
    if let Some(hit) = cache.get() {
        return *hit;
    }
    // A v4-mapped answer is the resolver standing in for an AAAA it did not ask for.
    let of_family = |a: &SocketAddr| match a.ip() {
        std::net::IpAddr::V4(_) => !v6,
        std::net::IpAddr::V6(ip) => v6 && ip.to_ipv4_mapped().is_none(),
    };
    let found = tokio::time::timeout(STUN_LOOKUP_CAP, async {
        for h in HOSTS {
            if let Ok(mut addrs) = tokio::net::lookup_host(*h).await {
                if let Some(hit) = addrs.find(|a| of_family(a)) {
                    return Some(hit);
                }
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    let hit = found.unwrap_or_else(|| (if v6 { STUN_V6_FALLBACK } else { STUN_V4_FALLBACK }).parse().expect("a literal address"));
    let _ = cache.set(hit);
    hit
}

/// Both STUN servers, IPv6's looked up only when it is asked.
async fn stun_pair(both: bool) -> (Option<SocketAddr>, Option<SocketAddr>) {
    let (v4, v6) = tokio::join!(resolve_stun(false), async { if both { Some(resolve_stun(true).await) } else { None } });
    (Some(v4), v6)
}

/// What the proxy's relay carried, by destination family (#179): the round trip
/// through it to a STUN server over IPv4 and over IPv6.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UdpReach {
    pub v4_ms: Option<u128>,
    pub v6_ms: Option<u128>,
    /// HTTP bind: the tunnel's outside address, as the proxy put it in `Proxy-Public-Address`.
    pub public_address: Option<SocketAddr>,
}

impl UdpReach {
    /// The faster family's round trip; None when neither came back.
    pub fn ms(&self) -> Option<u128> {
        match (self.v4_ms, self.v6_ms) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// QUIC sends names, so either family carries it; where it fails, Chrome uses TCP.
    pub fn quic(&self) -> bool {
        self.ms().is_some()
    }

    /// WebRTC through the relay needs IPv4: its peers and most STUN/TURN servers are IPv4.
    pub fn webrtc(&self) -> bool {
        self.v4_ms.is_some()
    }

    /// "ipv4", "ipv6": the families that came back.
    pub fn families(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.v4_ms.is_some() {
            out.push("ipv4");
        }
        if self.v6_ms.is_some() {
            out.push("ipv6");
        }
        out
    }
}

/// UDP RTT (ms) through the proxy's relay, whichever family answered first.
/// Err when unavailable (caller maps to `None`). SOCKS5 and HTTP only.
pub async fn probe_udp(entry: &ParsedProxy, timeout_ms: u64) -> Result<u128> {
    probe_udp_reach(entry, timeout_ms, false)
        .await?
        .ms()
        .ok_or_else(|| anyhow!("no UDP came back"))
}

/// Which families the proxy carries UDP to (#179): SOCKS5 by UDP_ASSOCIATE,
/// HTTP by bound UDP, HTTPS by bound UDP inside TLS ([`probe_tls`]). `both =
/// false` stops at IPv4, which alone decides the launch; through SOCKS5, IPv6
/// is still asked when IPv4 stayed silent, and never before IPv4 is decided (#226).
pub async fn probe_udp_reach(entry: &ParsedProxy, timeout_ms: u64, both: bool) -> Result<UdpReach> {
    // IPv6's lookup runs beside IPv4's probe; it is awaited only when IPv6 is asked (#226).
    let v6 = tokio::spawn(resolve_stun(true));
    let v4 = resolve_stun(false).await;
    probe_udp_lazy(entry, timeout_ms, Some(v4), async move { v6.await.ok() }, both).await
}

async fn probe_udp_via(
    entry: &ParsedProxy,
    timeout_ms: u64,
    stun_v4: Option<SocketAddr>,
    stun_v6: Option<SocketAddr>,
    both: bool,
) -> Result<UdpReach> {
    probe_udp_lazy(entry, timeout_ms, stun_v4, async move { stun_v6 }, both).await
}

async fn probe_udp_lazy(
    entry: &ParsedProxy,
    timeout_ms: u64,
    stun_v4: Option<SocketAddr>,
    stun_v6: impl std::future::Future<Output = Option<SocketAddr>>,
    both: bool,
) -> Result<UdpReach> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpStream, UdpSocket};
    use tokio::time::{timeout, Duration, Instant};

    if entry.scheme == ProxyScheme::Http {
        let stun_v6 = if both { stun_v6.await } else { None };
        return probe_bind(entry, timeout_ms, stun_v4, stun_v6, both).await;
    }
    if entry.scheme == ProxyScheme::Https {
        let stun_v6 = if both { stun_v6.await } else { None };
        let sticky = crate::proxy_tls::default_sticky_path();
        let tls = probe_tls_via(entry, timeout_ms, stun_v4, stun_v6, both, &sticky, &TlsSetup::default()).await?;
        return match tls.udp_error {
            Some(e) if tls.udp.ms().is_none() => Err(anyhow!(e)),
            _ => Ok(tls.udp),
        };
    }
    let dur = Duration::from_millis(timeout_ms);
    let started = Instant::now();
    let mut tcp = timeout(
        dur,
        TcpStream::connect(format!("{}:{}", entry.host, entry.port)),
    )
    .await
    .context("connect timeout")??;

    let auth_method: u8 = if entry.username.is_empty() { 0x00 } else { 0x02 };
    tcp.write_all(&[0x05, 0x01, auth_method]).await?;
    let mut greet = [0u8; 2];
    tcp.read_exact(&mut greet).await?;
    if greet[1] == 0xFF {
        return Err(anyhow!("no acceptable auth method"));
    }
    if auth_method == 0x02 {
        let mut buf = vec![0x01u8];
        buf.push(entry.username.len() as u8);
        buf.extend_from_slice(entry.username.as_bytes());
        buf.push(entry.password.len() as u8);
        buf.extend_from_slice(entry.password.as_bytes());
        tcp.write_all(&buf).await?;
        let mut ar = [0u8; 2];
        tcp.read_exact(&mut ar).await?;
        if ar[1] != 0x00 {
            return Err(anyhow!("auth failed"));
        }
    }
    // UDP_ASSOCIATE: cmd=0x03, ATYP=IPv4, addr=0.0.0.0, port=0
    tcp.write_all(&[0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0]).await?;
    let mut hdr = [0u8; 4];
    tcp.read_exact(&mut hdr).await?;
    if hdr[1] != 0x00 {
        return Err(anyhow!("UDP_ASSOCIATE refused (rep={:#x})", hdr[1]));
    }
    let ip: std::net::IpAddr = match hdr[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            tcp.read_exact(&mut ip).await?;
            std::net::Ipv4Addr::from(ip).into()
        }
        0x04 => {
            let mut ip = [0u8; 16];
            tcp.read_exact(&mut ip).await?;
            std::net::Ipv6Addr::from(ip).into()
        }
        _ => return Err(anyhow!("unsupported ATYP in UDP reply")),
    };
    let mut p = [0u8; 2];
    tcp.read_exact(&mut p).await?;
    // An unspecified BND.ADDR means "where you reached me".
    let ip = if ip.is_unspecified() { tcp.peer_addr()?.ip() } else { ip };
    let bind_addr = SocketAddr::new(ip, u16::from_be_bytes(p));

    let udp = UdpSocket::bind(if bind_addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }).await?;
    let mut relay = RelayStun { udp, relay: bind_addr, setup: started.elapsed(), asks: Vec::new(), stray: false };
    // One family at a time, IPv4 first: a relay that drops the whole association over an
    // IPv6 datagram lost the IPv4 answer too when both went out together (#226).
    let window = dur.min(Duration::from_millis(3000));
    let v4_rtt = match stun_v4 {
        Some(dst) => relay.ask(dst, (dur / 4).min(Duration::from_millis(1200)), Instant::now() + window).await?,
        None => None,
    };
    // IPv6 once IPv4 is decided: when both are asked, or for a relay that carried no IPv4 (#179).
    if both || v4_rtt.is_none() {
        if let Ok(Some(dst)) = timeout(STUN_LOOKUP_CAP, stun_v6).await {
            let window = v4_rtt.map_or(window, |r| (r * 2).clamp(Duration::from_secs(1), window.max(Duration::from_secs(1))));
            // A relay that fails over IPv6 must not take IPv4's answer with it.
            let _ = relay.ask(dst, (window / 2).min(Duration::from_millis(1200)), Instant::now() + window).await;
        }
    }
    // RFC 1928: the relay lives as long as the control connection.
    drop(tcp);
    let reach = relay.came_back();
    if reach.ms().is_none() {
        if stun_v4.is_none() && relay.asks.is_empty() {
            return Err(anyhow!("could not resolve a STUN server"));
        }
        return Err(anyhow!(if relay.stray {
            "UDP came back from the relay, but not as an answer to the STUN request"
        } else {
            "UDP reply timeout — proxy doesn't relay UDP"
        }));
    }
    Ok(reach)
}

/// STUN through one SOCKS5 relay, one family at a time; every answer counts whenever it comes.
struct RelayStun {
    udp: tokio::net::UdpSocket,
    relay: SocketAddr,
    /// Connect, login and UDP_ASSOCIATE: part of every family's round trip.
    setup: std::time::Duration,
    /// (IPv6, txid, sent at, round trip in ms)
    asks: Vec<(bool, [u8; 12], tokio::time::Instant, Option<u128>)>,
    /// A datagram came back that answered none of ours.
    stray: bool,
}

impl RelayStun {
    /// Asks `dst`, again `resend` after, and reads until it answers or `end`; its RTT if it did.
    async fn ask(&mut self, dst: SocketAddr, resend: std::time::Duration, end: tokio::time::Instant) -> Result<Option<std::time::Duration>> {
        use tokio::time::Instant;
        let txid: [u8; 12] = rand::random();
        let pkt = socks5_udp_stun(dst, &txid);
        let sent = Instant::now();
        self.udp.send_to(&pkt, self.relay).await?;
        self.asks.push((dst.is_ipv6(), txid, sent, None));
        let me = self.asks.len() - 1;
        let mut resend_at = Some(sent + resend);
        let mut buf = vec![0u8; 1500];
        loop {
            if self.asks[me].3.is_some() {
                return Ok(Some(Instant::now() - sent));
            }
            let wake = resend_at.map_or(end, |r| r.min(end));
            let Ok(r) = tokio::time::timeout_at(wake, self.udp.recv_from(&mut buf)).await else {
                if Instant::now() >= end {
                    return Ok(None);
                }
                resend_at = None;
                self.udp.send_to(&pkt, self.relay).await?;
                continue;
            };
            // Windows reports an ICMP "port unreachable" on the next read; what came back before stands.
            let (n, _) = match r {
                Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionRefused) => continue,
                r => r?,
            };
            match self.asks.iter_mut().find(|a| stun_success(&buf[..n], &a.1)) {
                Some(a) if a.3.is_none() => a.3 = Some((self.setup + (Instant::now() - a.2)).as_millis()),
                Some(_) => {}
                None => self.stray = true,
            }
        }
    }

    fn came_back(&self) -> UdpReach {
        let mut reach = UdpReach::default();
        for (v6, _, _, ms) in &self.asks {
            if *v6 {
                reach.v6_ms = reach.v6_ms.or(*ms);
            } else {
                reach.v4_ms = reach.v4_ms.or(*ms);
            }
        }
        reach
    }
}

/// The STUN server per family: IPv4 always, IPv6 with `both`, as in the launcher.
fn bind_asks(stun_v4: Option<SocketAddr>, stun_v6: Option<SocketAddr>, both: bool) -> Result<Vec<(bool, SocketAddr)>> {
    let asks: Vec<(bool, SocketAddr)> =
        stun_v4.map(|a| (false, a)).into_iter().chain(stun_v6.filter(|_| both).map(|a| (true, a))).collect();
    if asks.is_empty() {
        return Err(anyhow!("could not resolve a STUN server to probe UDP with"));
    }
    Ok(asks)
}

/// An HTTP proxy relays UDP by bound UDP: one tunnel, a context per STUN server.
async fn probe_bind(
    entry: &ParsedProxy,
    timeout_ms: u64,
    stun_v4: Option<SocketAddr>,
    stun_v6: Option<SocketAddr>,
    both: bool,
) -> Result<UdpReach> {
    use tokio::time::{timeout, Duration, Instant};
    let asks = bind_asks(stun_v4, stun_v6, both)?;
    let step = Duration::from_millis(timeout_ms);
    let started = Instant::now();
    let mut tcp = timeout(step, tokio::net::TcpStream::connect(crate::connect_udp::authority(entry)))
        .await
        .context("connect timeout")??;
    let _ = tcp.set_nodelay(true);
    crate::connect_udp::bind_probe_on(&mut tcp, entry, &asks, step, started).await.1
}

/// TLS to an HTTP proxy on its own port (CONTRACT §2): the handshake and the certificate passed
/// (proxy_tls.rs), the proxy answered HTTP inside TLS and took the login.
#[derive(Debug, Clone)]
pub struct TlsReach {
    /// Whose root the proxy's chain led to.
    pub trust: TlsTrust,
    /// TCP connect + TLS handshake, ms.
    pub ms: u128,
    /// UDP by bind inside TLS, as the engine would send it.
    pub udp: UdpReach,
    /// Why no UDP came back inside TLS; None when it did.
    pub udp_error: Option<String>,
}

/// TLS to an HTTP(S) proxy on its port, the certificate checked by the ShardX rules, then the
/// bind request inside TLS. Err when TLS is not usable (handshake, certificate, no HTTP answer,
/// a wrong login). A ShardX chain raises the floor in `sticky_path` (default: the SDK's data
/// folder, proxy_tls_sticky.json).
pub async fn probe_tls(entry: &ParsedProxy, timeout_ms: u64, both: bool, sticky_path: Option<&Path>) -> Result<TlsReach> {
    let (v4, v6) = stun_pair(both).await;
    let default = crate::proxy_tls::default_sticky_path();
    let sticky = sticky_path.unwrap_or(&default);
    probe_tls_via(entry, timeout_ms, v4, v6, both, sticky, &TlsSetup::default()).await
}

pub(crate) async fn probe_tls_via(
    entry: &ParsedProxy,
    timeout_ms: u64,
    stun_v4: Option<SocketAddr>,
    stun_v6: Option<SocketAddr>,
    both: bool,
    sticky_path: &Path,
    setup: &TlsSetup,
) -> Result<TlsReach> {
    use tokio::time::{Duration, Instant};
    if !matches!(entry.scheme, ProxyScheme::Http | ProxyScheme::Https) {
        return Err(anyhow!("TLS to the proxy is for HTTP proxies"));
    }
    let asks = bind_asks(stun_v4, stun_v6, both)?;
    let step = Duration::from_millis(timeout_ms);
    let started = Instant::now();
    let (mut stream, trust) = crate::proxy_tls::connect(&entry.host, entry.port, step, sticky_path, setup).await?;
    let ms = started.elapsed().as_millis();
    let (status, udp) = crate::connect_udp::bind_probe_on(&mut stream, entry, &asks, step, started).await;
    match status {
        None => Err(anyhow!("no HTTP answer inside TLS: {:#}", udp.err().unwrap_or_else(|| anyhow!("none")))),
        Some(407) => Err(anyhow!("the proxy did not accept the login (HTTP 407)")),
        Some(_) => Ok(TlsReach {
            trust,
            ms,
            udp: udp.as_ref().ok().copied().unwrap_or_default(),
            udp_error: udp.err().map(|e| format!("{e:#}")),
        }),
    }
}

/// What a launch does with the proxy ([`probe_proxy`]).
#[derive(Debug, Clone, Default)]
pub struct ProxyProbe {
    /// The UDP the launch can count on: inside TLS when `tls`.
    pub udp: UdpReach,
    /// Why no UDP came back; None when it did.
    pub udp_error: Option<String>,
    /// The engine gets `https://`: TLS to the proxy.
    pub tls: bool,
    /// The TLS check passed: whose root the chain led to.
    pub tls_trust: Option<TlsTrust>,
    /// The TLS check ran and failed: why.
    pub tls_error: Option<String>,
}

/// An engine without the ShardX proxy roots checks an https:// proxy against the system roots and
/// refuses ours: an http:// proxy goes to it without TLS.
pub const ENGINE_WITHOUT_PROXY_ROOTS: &str = "this engine does not check the ShardX proxy roots (an older build \
refuses https:// to the proxy): going without TLS; update the engine for TLS";

/// What a launch does with the proxy: the UDP it can count on and whether the engine gets TLS.
/// An `https://` proxy and `proxy_tls: Some(true)` are TLS whatever the check says (the engine
/// checks the certificate itself and refuses a bad one); `Some(false)` is plain; `None` asks both
/// side by side and takes TLS when it passed. `engine_tls`: the engine checks the ShardX proxy
/// roots ([`crate::engine_caps::checks_proxy_roots`]); without them an http:// proxy stays plain
/// whatever `proxy_tls` says, and `tls_error` says why. `both`: IPv6 too (the launch needs IPv4).
pub async fn probe_proxy(
    entry: &ParsedProxy,
    proxy_tls: Option<bool>,
    timeout_ms: u64,
    both: bool,
    sticky_path: Option<&Path>,
    engine_tls: bool,
) -> ProxyProbe {
    // SOCKS5 asks IPv6 once IPv4 is decided, so its lookup is awaited only then (#226).
    if entry.scheme == ProxyScheme::Socks5 {
        return match probe_udp_reach(entry, timeout_ms, both).await {
            Ok(udp) => ProxyProbe { udp, ..ProxyProbe::default() },
            Err(e) => ProxyProbe { udp_error: Some(format!("{e:#}")), ..ProxyProbe::default() },
        };
    }
    let (v4, v6) = stun_pair(both).await;
    let default = crate::proxy_tls::default_sticky_path();
    let sticky = sticky_path.unwrap_or(&default);
    probe_proxy_via(entry, proxy_tls, timeout_ms, v4, v6, both, sticky, &TlsSetup::default(), engine_tls).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn probe_proxy_via(
    entry: &ParsedProxy,
    proxy_tls: Option<bool>,
    timeout_ms: u64,
    stun_v4: Option<SocketAddr>,
    stun_v6: Option<SocketAddr>,
    both: bool,
    sticky_path: &Path,
    setup: &TlsSetup,
    engine_tls: bool,
) -> ProxyProbe {
    let plain = || async {
        match probe_udp_via(entry, timeout_ms, stun_v4, stun_v6, both).await {
            Ok(udp) => ProxyProbe { udp, ..ProxyProbe::default() },
            Err(e) => ProxyProbe { udp_error: Some(format!("{e:#}")), ..ProxyProbe::default() },
        }
    };
    let with_tls = |r: Result<TlsReach>| match r {
        Ok(t) => ProxyProbe { udp: t.udp, udp_error: t.udp_error, tls: true, tls_trust: Some(t.trust), tls_error: None },
        Err(e) => {
            let why = format!("{e:#}");
            ProxyProbe { udp_error: Some(why.clone()), tls: true, tls_error: Some(why), ..ProxyProbe::default() }
        }
    };
    let tls = || probe_tls_via(entry, timeout_ms, stun_v4, stun_v6, both, sticky_path, setup);
    match (entry.scheme, proxy_tls) {
        (ProxyScheme::Socks5, _) | (ProxyScheme::Http, Some(false)) => plain().await,
        // An engine that cannot take TLS to our proxy: plain, whatever was asked, and why.
        (ProxyScheme::Http, _) if !engine_tls => {
            ProxyProbe { tls_error: Some(ENGINE_WITHOUT_PROXY_ROOTS.into()), ..plain().await }
        }
        (ProxyScheme::Https, _) | (_, Some(true)) => with_tls(tls().await),
        (_, None) => {
            let (plain, tls) = tokio::join!(plain(), tls());
            match tls {
                Ok(_) => with_tls(tls),
                Err(e) => ProxyProbe { tls_error: Some(format!("{e:#}")), ..plain },
            }
        }
    }
}

/// A STUN Binding Request (RFC 5389) to `dst`, in a SOCKS5 UDP header of its family (ATYP 1 or 4).
fn socks5_udp_stun(dst: SocketAddr, txid: &[u8; 12]) -> Vec<u8> {
    let mut pkt = vec![0u8, 0, 0];
    match dst.ip() {
        std::net::IpAddr::V4(ip) => {
            pkt.push(0x01);
            pkt.extend_from_slice(&ip.octets());
        }
        std::net::IpAddr::V6(ip) => {
            pkt.push(0x04);
            pkt.extend_from_slice(&ip.octets());
        }
    }
    pkt.extend_from_slice(&dst.port().to_be_bytes());
    pkt.extend_from_slice(&[0x00, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42]);
    pkt.extend_from_slice(txid);
    pkt
}

/// A STUN Binding Success for `txid` anywhere in a relayed datagram: the cookie and our random
/// txid decide, not the wrapper, which some relays fill in their own way (RSV, FRAG, ATYP or none; #226).
fn stun_success(d: &[u8], txid: &[u8; 12]) -> bool {
    d.windows(20).any(|w| w[..2] == [0x01, 0x01] && w[4..8] == [0x21, 0x12, 0xA4, 0x42] && w[8..] == txid[..])
}

#[cfg(test)]
mod udp_tests {
    //! #179: both families through a fake relay on loopback that answers STUN itself.
    use super::*;

    const STUN4: &str = "192.0.2.1:3478";
    const STUN6: &str = "[2001:db8::1]:3478";

    /// How the fake relay behaves: per family, how long its answer takes (None: silent).
    #[derive(Clone, Copy, Default)]
    struct Relay {
        v4: Option<u64>,
        v6: Option<u64>,
        /// Its own wrapper: RSV and FRAG set, the source as a v4-mapped ATYP 4, bytes behind (#226).
        odd: bool,
        /// A bare STUN answer, no SOCKS5 header at all.
        bare: bool,
        /// An IPv6 datagram tears the association down: nothing is relayed after it (#226).
        v6_kills: bool,
    }

    /// Its relay sits at an IPv4 address whatever it carries; with no family it answers junk.
    async fn fake_udp_proxy(f: Relay) -> ParsedProxy {
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay = std::sync::Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let port = tcp.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut ctl, _) = tcp.accept().await.unwrap();
            let mut greet = [0u8; 3];
            ctl.read_exact(&mut greet).await.unwrap();
            ctl.write_all(&[0x05, 0x00]).await.unwrap();
            let mut ask = [0u8; 10];
            ctl.read_exact(&mut ask).await.unwrap();
            let mut rep = vec![0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1];
            rep.extend_from_slice(&relay.local_addr().unwrap().port().to_be_bytes());
            ctl.write_all(&rep).await.unwrap();
            let dead = std::sync::Arc::new(AtomicBool::new(false));
            let mut buf = [0u8; 1500];
            loop {
                let (n, from) = relay.recv_from(&mut buf).await.unwrap();
                let d = buf[..n].to_vec();
                let (head, carried) = if d[3] == 0x04 { (22, f.v6) } else { (10, f.v4) };
                if d[3] == 0x04 && f.v6_kills {
                    dead.store(true, Ordering::SeqCst);
                }
                let junk = f.v4.is_none() && f.v6.is_none();
                let Some(delay) = carried.or(junk.then_some(0)) else { continue };
                let mut answer = vec![0x01, 0x01, 0x00, 0x0c, 0x21, 0x12, 0xA4, 0x42];
                answer.extend_from_slice(if junk { &[0u8; 12][..] } else { &d[head + 8..head + 20] });
                answer.extend_from_slice(&[0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0x2f, 0x84, 0xe1, 0x12, 0xa6, 0x43]);
                let out = if f.bare {
                    answer
                } else if f.odd {
                    let mut out = vec![0x12, 0x34, 0x01, 0x04];
                    out.extend_from_slice(&"::ffff:192.0.2.1".parse::<std::net::Ipv6Addr>().unwrap().octets());
                    out.extend_from_slice(&3478u16.to_be_bytes());
                    out.extend_from_slice(&answer);
                    out.extend_from_slice(&[0xee; 5]);
                    out
                } else {
                    [&d[..head], &answer[..]].concat()
                };
                let (relay, dead) = (relay.clone(), dead.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                    if !dead.load(Ordering::SeqCst) {
                        let _ = relay.send_to(&out, from).await;
                    }
                });
            }
        });
        parse_proxy(&format!("socks5://127.0.0.1:{port}")).unwrap()
    }

    async fn probe_relay(f: Relay, both: bool) -> Result<UdpReach> {
        let p = fake_udp_proxy(f).await;
        probe_udp_via(&p, 6000, STUN4.parse().ok(), STUN6.parse().ok(), both).await
    }

    async fn probe_fake(v4: bool, v6: bool) -> Result<UdpReach> {
        probe_relay(Relay { v4: v4.then_some(0), v6: v6.then_some(0), ..Relay::default() }, true).await
    }

    #[tokio::test]
    async fn an_ipv4_only_relay_keeps_quic_and_webrtc() {
        let r = probe_fake(true, false).await.unwrap();
        assert_eq!(r.families(), ["ipv4"]);
        assert!(r.quic() && r.webrtc());
    }

    #[tokio::test]
    async fn an_ipv6_only_relay_at_an_ipv4_address_is_quic_without_webrtc() {
        let r = probe_fake(false, true).await.unwrap();
        assert_eq!(r.families(), ["ipv6"]);
        assert!(r.quic() && !r.webrtc());
        assert!(r.v6_ms.unwrap() < 1500, "IPv6's own round trip, not IPv4's wait: {r:?}");
        // At launch too: IPv6 is asked once IPv4 stayed silent.
        let r = probe_relay(Relay { v6: Some(0), ..Relay::default() }, false).await.unwrap();
        assert_eq!(r.families(), ["ipv6"]);
    }

    #[tokio::test]
    async fn a_relay_that_carries_neither_family_is_no_udp() {
        let err = probe_fake(false, false).await.unwrap_err();
        assert!(err.to_string().contains("not as an answer"), "{err}");
    }

    /// #226: answers in a wrapper of the relay's own making, or in none, are still answers.
    #[tokio::test]
    async fn an_answer_in_an_odd_wrapper_counts() {
        let odd = Relay { v4: Some(0), v6: Some(0), odd: true, ..Relay::default() };
        assert_eq!(probe_relay(odd, true).await.unwrap().families(), ["ipv4", "ipv6"]);
        let bare = Relay { v4: Some(0), bare: true, ..Relay::default() };
        assert!(probe_relay(bare, false).await.unwrap().webrtc());
    }

    /// #226: a relay that drops the association over an IPv6 datagram lost the IPv4
    /// answer still on its way when both went out together.
    #[tokio::test]
    async fn ipv6_is_asked_only_once_ipv4_is_decided() {
        let fragile = Relay { v4: Some(150), v6: Some(0), v6_kills: true, ..Relay::default() };
        assert_eq!(probe_relay(fragile, true).await.unwrap().families(), ["ipv4"]);
        assert!(probe_relay(fragile, false).await.unwrap().webrtc());
    }

    /// #226: IPv4 that takes 1–2 s is waited for, however fast IPv6 is.
    #[tokio::test]
    async fn a_slow_ipv4_answer_is_waited_for() {
        let slow = Relay { v4: Some(1800), v6: Some(50), ..Relay::default() };
        let r = probe_relay(slow, false).await.unwrap();
        assert!(r.webrtc() && r.v4_ms.unwrap() >= 1800, "{r:?}");
        assert_eq!(probe_relay(slow, true).await.unwrap().families(), ["ipv4", "ipv6"]);
    }

    /// By hand: `SHARDX_TEST_SOCKS5_PROXY=host:port:user:pass cargo test socks5_live -- --nocapture`.
    #[tokio::test]
    async fn socks5_live_relay_answers_stun() {
        let Ok(spec) = std::env::var("SHARDX_TEST_SOCKS5_PROXY") else {
            eprintln!("skipped: needs SHARDX_TEST_SOCKS5_PROXY=host:port:user:pass");
            return;
        };
        let p: Vec<&str> = spec.trim().splitn(4, ':').collect();
        let e = parse_proxy(&format!("socks5://{}:{}@{}:{}", p[2], p[3], p[0], p[1])).unwrap();
        for both in [true, false] {
            let started = std::time::Instant::now();
            let r = probe_udp_reach(&e, 6000, both).await.unwrap();
            eprintln!("live SOCKS5 (both={both}): v4 {:?} ms, v6 {:?} ms, {:?} in all", r.v4_ms, r.v6_ms, started.elapsed());
            assert!(r.quic());
        }
    }

    /// #226: a lookup that never answers AAAA does not hold IPv4 up.
    #[tokio::test]
    async fn a_resolver_silent_on_aaaa_holds_nothing_up() {
        let p = fake_udp_proxy(Relay { v4: Some(0), ..Relay::default() }).await;
        let started = std::time::Instant::now();
        let r = probe_udp_lazy(&p, 6000, STUN4.parse().ok(), std::future::pending(), false).await.unwrap();
        assert!(r.webrtc() && started.elapsed() < std::time::Duration::from_secs(1), "{:?}", started.elapsed());
        let p = fake_udp_proxy(Relay { v4: Some(0), ..Relay::default() }).await;
        let started = std::time::Instant::now();
        let r = probe_udp_lazy(&p, 6000, STUN4.parse().ok(), std::future::pending(), true).await.unwrap();
        assert_eq!(r.families(), ["ipv4"]);
        assert!(started.elapsed() < STUN_LOOKUP_CAP + std::time::Duration::from_secs(1), "{:?}", started.elapsed());
    }

    #[test]
    fn only_a_stun_success_for_our_request_counts() {
        let txid = [7u8; 12];
        let mut ok = vec![0, 0, 0, 0x01, 192, 0, 2, 1, 0x0d, 0x96];
        ok.extend_from_slice(&[0x01, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42]);
        ok.extend_from_slice(&txid);
        assert!(stun_success(&ok, &txid));
        assert!(!stun_success(&ok, &[8u8; 12]), "another request's answer");
        let mut odd = ok.clone();
        odd[..4].copy_from_slice(&[0xff, 0xff, 0x01, 0x09]);
        assert!(stun_success(&odd, &txid), "RSV, FRAG and ATYP of the relay's own");
        assert!(stun_success(&ok[10..], &txid), "no header at all");
        let mut echo = ok.clone();
        echo[10..12].copy_from_slice(&[0x00, 0x01]);
        assert!(!stun_success(&echo, &txid), "our own request sent back");
        assert!(!stun_success(&ok[..ok.len() - 1], &txid), "cut short");
    }

    use crate::connect_udp::tests::{fake_bind_proxy, server_config, Fake, PUBLIC};

    fn http(port: u16, password: &str, scheme: &str) -> ParsedProxy {
        parse_proxy(&format!("{scheme}://u:{password}@127.0.0.1:{port}")).unwrap()
    }

    #[tokio::test]
    async fn an_http_proxy_carries_both_families_in_one_bind_tunnel() {
        let (port, seen) = fake_bind_proxy(Fake::default()).await;
        let r = probe_udp_via(&http(port, "p", "http"), 3000, STUN4.parse().ok(), STUN6.parse().ok(), true).await.unwrap();
        assert_eq!(r.families(), ["ipv4", "ipv6"]);
        assert!(r.quic() && r.webrtc());
        assert_eq!(r.public_address, Some(PUBLIC.parse().unwrap()));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.heads.len(), 1);
        assert!(seen.heads[0].starts_with("GET /.well-known/masque/udp/%2A/%2A/ HTTP/1.1\r\n"));
        assert_eq!(seen.assigns, [(2, STUN4.parse().unwrap()), (4, STUN6.parse().unwrap())]);
    }

    #[tokio::test]
    async fn the_launch_asks_an_http_proxy_for_ipv4_only() {
        let (port, seen) = fake_bind_proxy(Fake::default()).await;
        let r = probe_udp_via(&http(port, "p", "http"), 3000, STUN4.parse().ok(), STUN6.parse().ok(), false).await.unwrap();
        assert_eq!(r.families(), ["ipv4"]);
        assert_eq!(seen.lock().unwrap().assigns, [(2, STUN4.parse().unwrap())]);
    }

    #[tokio::test]
    async fn a_closed_ipv6_context_leaves_ipv4() {
        let (port, _) = fake_bind_proxy(Fake { v6: false, ..Fake::default() }).await;
        let r = probe_udp_via(&http(port, "p", "http"), 3000, STUN4.parse().ok(), STUN6.parse().ok(), true).await.unwrap();
        assert_eq!(r.families(), ["ipv4"]);
    }

    #[tokio::test]
    async fn a_lost_datagram_is_sent_once_more_and_the_context_assigned_once() {
        let (port, seen) = fake_bind_proxy(Fake { drop: 1, ..Fake::default() }).await;
        let r = probe_udp_via(&http(port, "p", "http"), 3000, STUN4.parse().ok(), None, false).await.unwrap();
        assert_eq!(r.families(), ["ipv4"]);
        let seen = seen.lock().unwrap();
        assert_eq!((seen.datagrams, seen.assigns.len()), (2, 1));
    }

    #[tokio::test]
    async fn a_wrong_login_for_bind_is_no_udp_and_says_407() {
        let (port, _) = fake_bind_proxy(Fake::default()).await;
        let err = probe_udp_via(&http(port, "x", "http"), 3000, STUN4.parse().ok(), STUN6.parse().ok(), true).await.unwrap_err();
        assert!(err.to_string().contains("HTTP 407"), "{err}");
    }

    #[tokio::test]
    async fn a_proxy_without_bind_is_no_udp() {
        for (fake, want) in [
            (Fake { bind: false, ..Fake::default() }, "HTTP 400"),
            (Fake { bind_header: false, ..Fake::default() }, "without Connect-UDP-Bind"),
        ] {
            let (port, _) = fake_bind_proxy(fake).await;
            let err = probe_udp_via(&http(port, "p", "http"), 3000, STUN4.parse().ok(), None, false).await.unwrap_err();
            assert!(err.to_string().contains(want), "{err}");
        }
    }

    /// The ShardX roots of testdata/proxy_tls, and a sticky file of the test's own.
    fn tls_setup() -> (TlsSetup, std::path::PathBuf) {
        let setup = TlsSetup { roots: Some(Some(crate::proxy_tls::tests::roots())), public: Some(Vec::new()) };
        let sticky = std::env::temp_dir().join(format!("shardx-sticky-{}.json", rand::random::<u64>()));
        (setup, sticky)
    }

    #[tokio::test]
    async fn bind_inside_tls_with_a_shardx_chain() {
        let (port, seen) = fake_bind_proxy(Fake { tls: Some(server_config("a_g1", false)), v6: false, ..Fake::default() }).await;
        let (setup, sticky) = tls_setup();
        let r = probe_tls_via(&http(port, "p", "http"), 3000, STUN4.parse().ok(), STUN6.parse().ok(), true, &sticky, &setup)
            .await
            .unwrap();
        assert_eq!(r.trust, TlsTrust::ShardX);
        assert_eq!(r.udp.families(), ["ipv4"]);
        assert_eq!(r.udp.public_address, Some(PUBLIC.parse().unwrap()));
        assert_eq!(seen.lock().unwrap().tls, 1);
        assert_eq!(
            crate::proxy_tls::read_sticky(&sticky),
            crate::proxy_tls::Sticky { primary_distrusted: false, min_generation: 1 }
        );
        let _ = std::fs::remove_file(&sticky);
    }

    #[tokio::test]
    async fn tls_refusals_say_why_and_send_nothing() {
        let (setup, sticky) = tls_setup();
        for (bundle, tls12, want) in [
            ("a_g1_other_ip", false, "certificate of the proxy"),
            ("a_g1_expired", false, "Expired"),
            ("a_nogen", false, "without a generation"),
            ("s_g9", false, "certificate of the proxy"),
            ("a_g1", true, "TLS"),
        ] {
            let (port, seen) = fake_bind_proxy(Fake { tls: Some(server_config(bundle, tls12)), ..Fake::default() }).await;
            let err = probe_tls_via(&http(port, "p", "http"), 3000, STUN4.parse().ok(), None, false, &sticky, &setup)
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains(want), "{bundle}: {err}");
            assert!(seen.lock().unwrap().heads.is_empty(), "{bundle}: nothing sent through a refused TLS");
        }
        assert!(!sticky.exists());
    }

    #[tokio::test]
    async fn a_wrong_login_inside_tls_is_not_usable_and_no_bind_still_is() {
        let (setup, sticky) = tls_setup();
        let (port, _) = fake_bind_proxy(Fake { tls: Some(server_config("a_g1", false)), ..Fake::default() }).await;
        let err = probe_tls_via(&http(port, "x", "http"), 3000, STUN4.parse().ok(), None, false, &sticky, &setup)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("407"), "{err}");
        let (port, _) = fake_bind_proxy(Fake { tls: Some(server_config("a_g1", false)), bind: false, ..Fake::default() }).await;
        let r = probe_tls_via(&http(port, "p", "http"), 3000, STUN4.parse().ok(), None, false, &sticky, &setup).await.unwrap();
        assert!(r.udp.ms().is_none());
        assert!(r.udp_error.unwrap().contains("HTTP 400"));
        let _ = std::fs::remove_file(&sticky);
    }

    #[tokio::test]
    async fn launch_choice_auto_off_on_and_https() {
        let (setup, sticky) = tls_setup();
        let choose = |port: u16, scheme: &'static str, tls: Option<bool>| {
            let (setup, sticky) = (setup.clone(), sticky.clone());
            async move {
                probe_proxy_via(&http(port, "p", scheme), tls, 3000, STUN4.parse().ok(), None, false, &sticky, &setup, true).await
            }
        };
        let both_ways = || Fake { tls: Some(server_config("a_g1", false)), plain_too: true, ..Fake::default() };
        // Auto takes TLS when it passes…
        let (port, seen) = fake_bind_proxy(both_ways()).await;
        let r = choose(port, "http", None).await;
        assert!(r.tls && r.tls_trust == Some(TlsTrust::ShardX), "{r:?}");
        assert_eq!(r.udp.families(), ["ipv4"]);
        assert_eq!(seen.lock().unwrap().tls, 1);
        // …and stays plain when it does not.
        let (port, _) = fake_bind_proxy(Fake { tls: Some(server_config("a_g1_other_ip", false)), plain_too: true, ..Fake::default() }).await;
        let r = choose(port, "http", None).await;
        assert!(!r.tls && r.tls_error.as_deref().unwrap_or_default().contains("certificate"), "{r:?}");
        assert_eq!(r.udp.families(), ["ipv4"]);
        // Off never tries TLS.
        let (port, seen) = fake_bind_proxy(both_ways()).await;
        let r = choose(port, "http", Some(false)).await;
        assert!(!r.tls && r.tls_error.is_none());
        assert_eq!(seen.lock().unwrap().tls, 0);
        // On and https:// are TLS even when the check fails.
        let (port, _) = fake_bind_proxy(Fake::default()).await;
        let r = choose(port, "http", Some(true)).await;
        assert!(r.tls && r.tls_error.is_some() && r.udp.ms().is_none());
        let (port, _) = fake_bind_proxy(Fake { tls: Some(server_config("a_g1", false)), ..Fake::default() }).await;
        let r = choose(port, "https", Some(false)).await;
        assert!(r.tls && r.tls_trust.is_some(), "{r:?}");
        assert_eq!(r.udp.families(), ["ipv4"]);
        let _ = std::fs::remove_file(&sticky);
    }

    #[tokio::test]
    async fn an_engine_without_the_roots_keeps_an_http_proxy_plain_and_says_why() {
        let (setup, sticky) = tls_setup();
        let both_ways = || Fake { tls: Some(server_config("a_g1", false)), plain_too: true, ..Fake::default() };
        for choice in [None, Some(true)] {
            let (port, seen) = fake_bind_proxy(both_ways()).await;
            let r = probe_proxy_via(&http(port, "p", "http"), choice, 3000, STUN4.parse().ok(), None, false, &sticky, &setup, false).await;
            assert!(!r.tls, "{choice:?}");
            assert_eq!(seen.lock().unwrap().tls, 0, "no TLS tried for an engine that cannot take it");
            assert_eq!(r.udp.families(), ["ipv4"]);
            assert!(r.tls_error.as_deref().unwrap_or_default().contains("does not check the ShardX proxy roots"));
        }
        let (port, _) = fake_bind_proxy(both_ways()).await;
        let r = probe_proxy_via(&http(port, "p", "http"), Some(false), 3000, STUN4.parse().ok(), None, false, &sticky, &setup, false).await;
        assert!(!r.tls && r.tls_error.is_none());
        let (port, _) = fake_bind_proxy(Fake { tls: Some(server_config("a_g1", false)), ..Fake::default() }).await;
        let r = probe_proxy_via(&http(port, "p", "https"), None, 3000, STUN4.parse().ok(), None, false, &sticky, &setup, false).await;
        assert!(r.tls && r.tls_trust.is_some(), "an https:// proxy is left as it is: {r:?}");
        let _ = std::fs::remove_file(&sticky);
    }

    #[test]
    fn tls_turns_an_http_proxy_into_https_for_the_engine() {
        let p = parse_proxy("http://u%40x:p%3A@10.0.0.1:8080").unwrap();
        assert_eq!(proxy_to_arg(&p), "http://u%40x:p%3A@10.0.0.1:8080");
        assert_eq!(proxy_to_arg_tls(&p, true), "https://u%40x:p%3A@10.0.0.1:8080");
        assert_eq!(proxy_to_arg_tls(&parse_proxy("socks5://h:1").unwrap(), true), "socks5://h:1");
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the variable must hold still through the probe
    async fn an_https_proxy_is_asked_inside_tls() {
        let turn = crate::proxy_tls::tests::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let p = parse_proxy("https://127.0.0.1:1").unwrap();
        let err = probe_udp_via(&p, 3000, STUN4.parse().ok(), None, false).await.unwrap_err();
        drop(turn);
        assert!(err.to_string().contains("connect"), "{err}");
    }

    /// Live: `SHARDX_TEST_TLS_PROXY=host:port:user:pass cargo test proxy_tls_live -- --nocapture`, on
    /// the built-in roots, or on a stand's with `SHARDX_PROXY_TLS_ROOTS=roots.pem`.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the variable must hold still through the probe
    async fn proxy_tls_live_bind_inside_tls_with_a_shardx_chain() {
        let Ok(spec) = std::env::var("SHARDX_TEST_TLS_PROXY") else {
            eprintln!("skipped: needs SHARDX_TEST_TLS_PROXY=host:port:user:pass");
            return;
        };
        let turn = crate::proxy_tls::tests::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let p: Vec<&str> = spec.trim().splitn(4, ':').collect();
        let mut e = ParsedProxy {
            scheme: ProxyScheme::Http,
            host: p[0].into(),
            port: p[1].parse().unwrap(),
            username: p[2].into(),
            password: p[3].into(),
            tls_sticky_path: None,
        };
        let sticky = std::env::temp_dir().join(format!("shardx-sticky-{}.json", rand::random::<u64>()));
        let r = probe_tls(&e, 6000, true, Some(&sticky)).await.unwrap();
        eprintln!(
            "live TLS: trust {:?} {} ms, UDP {:?} public {:?}, {:?}",
            r.trust, r.ms, r.udp.families(), r.udp.public_address, r.udp_error
        );
        assert_eq!(r.trust, TlsTrust::ShardX);
        assert!(r.udp.webrtc(), "{:?}", r.udp_error);
        assert!(crate::proxy_tls::read_sticky(&sticky).min_generation >= 1);
        let plain = probe_udp_reach(&e, 6000, false).await.unwrap();
        assert!(plain.webrtc());
        e.password.push('x');
        let err = probe_tls(&e, 6000, false, Some(&sticky)).await.unwrap_err().to_string();
        drop(turn);
        assert!(err.contains("407"), "{err}");
        let _ = std::fs::remove_file(&sticky);
    }
}
