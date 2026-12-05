//! UDP through an HTTP proxy: bound UDP (draft-ietf-masque-connect-udp-listen-16), as the engine
//! does it. One tunnel for any number of targets: `GET /.well-known/masque/udp/%2A/%2A/` with
//! `Connect-UDP-Bind: ?1`, answered 101 with the same header and `Proxy-Public-Address`. A
//! COMPRESSION_ASSIGN registers a STUN server per context (2 for IPv4, 4 for IPv6), the proxy
//! answers ACK or CLOSE, and the datagrams of a context carry only the payload. The capsules go
//! right behind the request: nothing waits for the 101 or the ACK. A proxy that answers 400, or 101
//! without Connect-UDP-Bind, does not bind (TunnelMate before bind, or someone else's): no UDP.
//! Plain CONNECT-UDP (one target per request) is no longer served.

use std::net::SocketAddr;

use anyhow::{anyhow, bail, Context, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{timeout, timeout_at, Duration, Instant};

use crate::proxy::{ParsedProxy, UdpReach};

const MAX_HEAD: usize = 16 * 1024;
pub(crate) const BIND_PATH: &str = "/.well-known/masque/udp/%2A/%2A/";
pub(crate) const CAPSULE_DATAGRAM: u64 = 0x00;
pub(crate) const COMPRESSION_ASSIGN: u64 = 0x11;
pub(crate) const COMPRESSION_ACK: u64 = 0x12;
pub(crate) const COMPRESSION_CLOSE: u64 = 0x13;
/// Client contexts are even and start at 2.
const CTX_V4: u64 = 2;
const CTX_V6: u64 = 4;
const STUN_MAGIC: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];

fn bare_host(host: &str) -> &str {
    host.trim_start_matches('[').trim_end_matches(']')
}

/// `host:port` of the proxy, an IPv6 host in brackets.
pub(crate) fn authority(p: &ParsedProxy) -> String {
    let host = bare_host(&p.host);
    if host.contains(':') {
        format!("[{host}]:{}", p.port)
    } else {
        format!("{host}:{}", p.port)
    }
}

pub(crate) fn request(p: &ParsedProxy) -> String {
    let mut req = format!(
        "GET {BIND_PATH} HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: connect-udp\r\nCapsule-Protocol: ?1\r\nConnect-UDP-Bind: ?1\r\n",
        authority(p)
    );
    if !p.username.is_empty() || !p.password.is_empty() {
        let token = crate::proxy_tls::base64(format!("{}:{}", p.username, p.password).as_bytes());
        req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    req.push_str("\r\n");
    req
}

pub(crate) fn put_varint(out: &mut Vec<u8>, v: u64) {
    if v < 1 << 6 {
        out.push(v as u8);
    } else if v < 1 << 14 {
        out.extend_from_slice(&(0x4000 | v as u16).to_be_bytes());
    } else if v < 1 << 30 {
        out.extend_from_slice(&(0x8000_0000 | v as u32).to_be_bytes());
    } else {
        out.extend_from_slice(&(0xc000_0000_0000_0000 | v).to_be_bytes());
    }
}

/// (value, length), `None` when `buf` holds only part of it.
pub(crate) fn get_varint(buf: &[u8]) -> Option<(u64, usize)> {
    let first = *buf.first()?;
    let len = 1usize << (first >> 6);
    if buf.len() < len {
        return None;
    }
    let v = buf[1..len].iter().fold(u64::from(first & 0x3f), |v, b| (v << 8) | u64::from(*b));
    Some((v, len))
}

pub(crate) fn capsule(kind: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 8);
    put_varint(&mut out, kind);
    put_varint(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

/// COMPRESSION_ASSIGN of a compressed context: IP version, address, port.
pub(crate) fn assign_capsule(ctx: u64, dst: SocketAddr) -> Vec<u8> {
    let mut body = Vec::with_capacity(28);
    put_varint(&mut body, ctx);
    match dst {
        SocketAddr::V4(a) => {
            body.push(4);
            body.extend_from_slice(&a.ip().octets());
        }
        SocketAddr::V6(a) => {
            body.push(6);
            body.extend_from_slice(&a.ip().octets());
        }
    }
    body.extend_from_slice(&dst.port().to_be_bytes());
    capsule(COMPRESSION_ASSIGN, &body)
}

pub(crate) fn datagram_capsule(ctx: u64, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + 8);
    put_varint(&mut body, ctx);
    body.extend_from_slice(payload);
    capsule(CAPSULE_DATAGRAM, &body)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Capsule {
    pub kind: u64,
    /// Context ID; None for a type unknown here.
    pub ctx: Option<u64>,
    /// The body after the context ID.
    pub body: Vec<u8>,
}

/// Takes the complete capsules off the front of `buf`.
pub(crate) fn take_capsules(buf: &mut Vec<u8>) -> Vec<Capsule> {
    let mut out = Vec::new();
    let mut used = 0;
    loop {
        let Some((kind, a)) = get_varint(&buf[used..]) else { break };
        let Some((len, b)) = get_varint(&buf[used + a..]) else { break };
        let len = len as usize;
        if buf.len() < used + a + b + len {
            break;
        }
        let body = &buf[used + a + b..used + a + b + len];
        let known = matches!(kind, CAPSULE_DATAGRAM | COMPRESSION_ASSIGN | COMPRESSION_ACK | COMPRESSION_CLOSE);
        out.push(match get_varint(body).filter(|_| known) {
            Some((ctx, c)) => Capsule { kind, ctx: Some(ctx), body: body[c..].to_vec() },
            None => Capsule { kind, ctx: None, body: body.to_vec() },
        });
        used += a + b + len;
    }
    buf.drain(..used);
    out
}

/// The answer to the bind request: status, headers (lower-case names), the bytes behind the head.
#[derive(Debug)]
pub(crate) struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub rest: Vec<u8>,
}

impl Answer {
    fn values(&self, name: &str) -> Vec<&str> {
        self.headers.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str()).collect()
    }
}

/// Parses a complete head in `buf`; None until it is complete.
pub(crate) fn parse_answer(buf: &[u8]) -> Result<Option<Answer>> {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        if buf.len() > MAX_HEAD {
            bail!("the proxy answered the bind request with an oversized head");
        }
        return Ok(None);
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .filter(|l| l.starts_with("HTTP/"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .context("the proxy's answer to the bind request is not HTTP")?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Ok(Some(Answer { status, headers, rest: buf[end + 4..].to_vec() }))
}

/// Checks a complete answer: the Proxy-Public-Address of an open tunnel (None when absent), or why
/// there is no tunnel.
pub(crate) fn opened(a: &Answer) -> Result<Option<SocketAddr>> {
    match a.status {
        101 => {
            // A Boolean structured field set to true: one field line, `?1` (parameters ignored).
            let bind = a.values("connect-udp-bind");
            if bind.len() != 1 || bind[0].split(';').next().map(str::trim) != Some("?1") {
                bail!("the proxy does not bind UDP: it answered 101 without Connect-UDP-Bind");
            }
            Ok(a.values("proxy-public-address").first().and_then(|v| v.trim_matches('"').parse().ok()))
        }
        407 => bail!("the proxy did not accept the login for UDP (HTTP 407)"),
        400 => bail!("the proxy does not bind UDP (HTTP 400): TunnelMate before bind, or another proxy"),
        other => bail!("the proxy does not relay UDP: the bind request answered HTTP {other}"),
    }
}

/// Reads the answer head (with `step` per read).
pub(crate) async fn read_answer<S: AsyncRead + Unpin>(stream: &mut S, step: Duration) -> Result<Answer> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(a) = parse_answer(&buf)? {
            return Ok(a);
        }
        let n = timeout(step, stream.read(&mut chunk)).await.map_err(|_| anyhow!("no answer to the bind request"))??;
        if n == 0 {
            bail!("the proxy closed the connection instead of answering the bind request");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn stun_request(txid: &[u8; 12]) -> Vec<u8> {
    let mut stun = vec![0x00u8, 0x01, 0x00, 0x00];
    stun.extend_from_slice(&STUN_MAGIC);
    stun.extend_from_slice(txid);
    stun
}

fn is_stun_success(d: &[u8], txid: &[u8; 12]) -> bool {
    d.len() >= 20 && d[..2] == [0x01, 0x01] && d[4..8] == STUN_MAGIC && d[8..20] == txid[..]
}

/// A bind tunnel on `stream` (a plain or TLS stream, connected): one STUN Binding per family in a
/// context of its own. The HTTP status of the answer (None without one) and what came back.
pub(crate) async fn bind_probe_on<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    p: &ParsedProxy,
    asks: &[(bool, SocketAddr)],
    step: Duration,
    started: Instant,
) -> (Option<u16>, Result<UdpReach>) {
    struct Ctx {
        id: u64,
        v6: bool,
        dst: SocketAddr,
        txid: [u8; 12],
        datagram: Vec<u8>,
    }
    let ctxs: Vec<Ctx> = asks
        .iter()
        .map(|&(v6, dst)| {
            let id = if v6 { CTX_V6 } else { CTX_V4 };
            let txid: [u8; 12] = rand::random();
            Ctx { id, v6, dst, txid, datagram: datagram_capsule(id, &stun_request(&txid)) }
        })
        .collect();
    let mut out = request(p).into_bytes();
    for c in &ctxs {
        out.extend(assign_capsule(c.id, c.dst));
        out.extend_from_slice(&c.datagram);
    }
    if let Err(e) = stream.write_all(&out).await {
        return (None, Err(anyhow!("the UDP tunnel broke: {e}")));
    }
    let answer = match read_answer(stream, step).await {
        Ok(a) => a,
        Err(e) => return (None, Err(e)),
    };
    let status = Some(answer.status);
    let public = match opened(&answer) {
        Ok(p) => p,
        Err(e) => return (status, Err(e)),
    };

    let mut inbox = answer.rest;
    let mut got: Vec<Option<u128>> = vec![None; ctxs.len()];
    let mut refused: Vec<Option<String>> = vec![None; ctxs.len()];
    // A lost datagram is sent once more (never the ASSIGN: a second one is a protocol error).
    let sent = Instant::now();
    let mut resend_at = Some(sent + (step / 4).min(Duration::from_millis(1200)));
    let end = sent + step.min(Duration::from_millis(3000));
    let mut chunk = [0u8; 4096];
    let pending = |got: &[Option<u128>], refused: &[Option<String>]| -> Vec<usize> {
        (0..got.len()).filter(|&i| got[i].is_none() && refused[i].is_none()).collect()
    };
    loop {
        for k in take_capsules(&mut inbox) {
            let Some(i) = ctxs.iter().position(|c| Some(c.id) == k.ctx) else { continue };
            if got[i].is_some() {
                continue;
            }
            if k.kind == COMPRESSION_CLOSE {
                refused[i] = Some(format!("the proxy refused UDP to {} (COMPRESSION_CLOSE)", ctxs[i].dst));
            } else if k.kind == CAPSULE_DATAGRAM && is_stun_success(&k.body, &ctxs[i].txid) {
                got[i] = Some(started.elapsed().as_millis());
            }
        }
        if pending(&got, &refused).is_empty() {
            break;
        }
        let wake = resend_at.map_or(end, |r| r.min(end));
        match timeout_at(wake, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => inbox.extend_from_slice(&chunk[..n]),
            Ok(Err(e)) => return (status, Err(anyhow!("the UDP tunnel broke: {e}"))),
            Err(_) if Instant::now() >= end => break,
            Err(_) => {
                resend_at = None;
                let again: Vec<u8> =
                    pending(&got, &refused).iter().flat_map(|&i| ctxs[i].datagram.iter().copied()).collect();
                if let Err(e) = stream.write_all(&again).await {
                    return (status, Err(anyhow!("the UDP tunnel broke: {e}")));
                }
            }
        }
    }
    let mut reach = UdpReach { public_address: public, ..UdpReach::default() };
    for (c, ms) in ctxs.iter().zip(&got) {
        if c.v6 {
            reach.v6_ms = *ms;
        } else {
            reach.v4_ms = *ms;
        }
    }
    if reach.ms().is_none() {
        let why = ctxs
            .iter()
            .zip(&refused)
            .find_map(|(_, r)| r.clone())
            .unwrap_or_else(|| "no UDP came back through the proxy's bind tunnel".into());
        return (status, Err(anyhow!(why)));
    }
    (status, Ok(reach))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::proxy::ProxyScheme;
    use std::net::IpAddr;
    use std::sync::{Arc, Mutex};

    pub(crate) const PUBLIC: &str = "203.0.113.9:40000";

    fn entry(user: &str, pass: &str, host: &str, port: u16) -> ParsedProxy {
        ParsedProxy {
            scheme: ProxyScheme::Http,
            host: host.into(),
            port,
            username: user.into(),
            password: pass.into(),
            tls_sticky_path: None,
        }
    }

    /// What a fake proxy saw.
    #[derive(Default, Debug)]
    pub(crate) struct Seen {
        pub heads: Vec<String>,
        pub assigns: Vec<(u64, SocketAddr)>,
        pub datagrams: usize,
        pub tls: usize,
    }

    /// How a fake proxy behaves.
    #[derive(Clone)]
    pub(crate) struct Fake {
        pub bind: bool,
        pub bind_header: bool,
        pub v6: bool,
        pub drop: usize,
        /// TLS for every connection, or with `plain_too` only for one that starts with 0x16.
        pub tls: Option<Arc<tokio_rustls::rustls::ServerConfig>>,
        pub plain_too: bool,
    }

    impl Default for Fake {
        fn default() -> Self {
            Fake { bind: true, bind_header: true, v6: true, drop: 0, tls: None, plain_too: false }
        }
    }

    /// A TLS server config from a fixture bundle (leaf, intermediate, key).
    pub(crate) fn server_config(bundle: &str, tls12_only: bool) -> Arc<tokio_rustls::rustls::ServerConfig> {
        use tokio_rustls::rustls::pki_types::{pem::PemObject, PrivateKeyDer};
        let pem = crate::proxy_tls::tests::fixture(bundle);
        let chain = crate::proxy_tls::pem_certificates(&pem).unwrap();
        let key = PrivateKeyDer::from_pem_slice(&pem).unwrap();
        let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
        let versions: &[&tokio_rustls::rustls::SupportedProtocolVersion] = if tls12_only {
            &[&tokio_rustls::rustls::version::TLS12]
        } else {
            &[&tokio_rustls::rustls::version::TLS13]
        };
        let mut cfg = tokio_rustls::rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Arc::new(cfg)
    }

    /// Bound UDP per request, as TunnelMate serves it: ACK for an IPv4 target, CLOSE for an IPv6
    /// one when `v6` is off; STUN answered by the proxy itself after an unknown capsule. A wrong
    /// login (not u:p) gets 407, `bind: false` the 400 of a proxy without bind.
    pub(crate) async fn fake_bind_proxy(fake: Fake) -> (u16, Arc<Mutex<Seen>>) {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let s = seen.clone();
        tokio::spawn(async move {
            while let Ok((c, _)) = tcp.accept().await {
                let (seen, fake) = (s.clone(), fake.clone());
                tokio::spawn(async move {
                    let mut first = [0u8; 1];
                    let wrap = match &fake.tls {
                        Some(_) if fake.plain_too => matches!(c.peek(&mut first).await, Ok(1) if first[0] == 0x16),
                        Some(_) => true,
                        None => false,
                    };
                    if wrap {
                        let acceptor = tokio_rustls::TlsAcceptor::from(fake.tls.clone().unwrap());
                        if let Ok(t) = acceptor.accept(c).await {
                            seen.lock().unwrap().tls += 1;
                            serve(t, fake, seen).await;
                        }
                    } else {
                        serve(c, fake, seen).await;
                    }
                });
            }
        });
        (port, seen)
    }

    async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut c: S, mut fake: Fake, seen: Arc<Mutex<Seen>>) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            match c.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        };
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        seen.lock().unwrap().heads.push(head.clone());
        if !head.lines().any(|l| l == "Proxy-Authorization: Basic dTpw") {
            let _ = c.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n").await;
            return;
        }
        if !fake.bind || !head.lines().any(|l| l == "Connect-UDP-Bind: ?1") {
            let _ = c.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            return;
        }
        let mut answer = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: connect-udp\r\nCapsule-Protocol: ?1\r\n".to_string();
        if fake.bind_header {
            answer.push_str("Connect-UDP-Bind: ?1\r\n");
        }
        answer.push_str(&format!("Proxy-Public-Address: \"{PUBLIC}\"\r\n\r\n"));
        if c.write_all(answer.as_bytes()).await.is_err() {
            return;
        }
        let mut inbox = buf[end + 4..].to_vec();
        let mut open = Vec::new();
        loop {
            let mut out = Vec::new();
            for k in take_capsules(&mut inbox) {
                let Some(ctx) = k.ctx else { continue };
                if k.kind == COMPRESSION_ASSIGN {
                    let n = if k.body[0] == 4 { 4 } else { 16 };
                    let ip: IpAddr = if n == 4 {
                        <[u8; 4]>::try_from(&k.body[1..5]).unwrap().into()
                    } else {
                        <[u8; 16]>::try_from(&k.body[1..17]).unwrap().into()
                    };
                    let port = u16::from_be_bytes([k.body[1 + n], k.body[2 + n]]);
                    seen.lock().unwrap().assigns.push((ctx, SocketAddr::new(ip, port)));
                    let mut id = Vec::new();
                    put_varint(&mut id, ctx);
                    if n == 16 && !fake.v6 {
                        out.extend(capsule(COMPRESSION_CLOSE, &id));
                    } else {
                        open.push(ctx);
                        out.extend(capsule(COMPRESSION_ACK, &id));
                    }
                } else if k.kind == CAPSULE_DATAGRAM && open.contains(&ctx) {
                    seen.lock().unwrap().datagrams += 1;
                    if fake.drop > 0 {
                        fake.drop -= 1;
                        continue;
                    }
                    let mut reply = vec![0x01, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42];
                    reply.extend_from_slice(&k.body[8..20]);
                    out.extend_from_slice(&[0x2a, 1, b'z']);
                    out.extend(datagram_capsule(ctx, &reply));
                }
            }
            if !out.is_empty() && c.write_all(&out).await.is_err() {
                return;
            }
            match c.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => inbox.extend_from_slice(&chunk[..n]),
            }
        }
    }

    #[test]
    fn the_bind_request_asks_for_any_target_with_the_login() {
        let with = request(&entry("u", "p", "127.0.0.1", 1));
        assert!(with.starts_with("GET /.well-known/masque/udp/%2A/%2A/ HTTP/1.1\r\nHost: 127.0.0.1:1\r\n"), "{with}");
        for h in ["Connection: Upgrade", "Upgrade: connect-udp", "Capsule-Protocol: ?1", "Connect-UDP-Bind: ?1", "Proxy-Authorization: Basic dTpw"] {
            assert!(with.contains(&format!("{h}\r\n")), "{h}");
        }
        assert!(with.ends_with("\r\n\r\n"));
        assert!(!request(&entry("", "", "127.0.0.1", 1)).contains("Proxy-Authorization"));
    }

    #[test]
    fn an_ipv6_proxy_goes_in_brackets_as_url_parsing_leaves_it_or_not() {
        assert!(request(&entry("", "", "2001:db8::1", 8080)).contains("\r\nHost: [2001:db8::1]:8080\r\n"));
        let parsed = crate::proxy::parse_proxy("http://[2001:db8::1]:8080").unwrap();
        assert!(request(&parsed).contains("\r\nHost: [2001:db8::1]:8080\r\n"));
    }

    #[test]
    fn assign_carries_the_family_the_address_and_the_port() {
        assert_eq!(
            assign_capsule(2, "74.125.250.129:19302".parse().unwrap()),
            [0x11, 8, 2, 4, 74, 125, 250, 129, 0x4b, 0x66]
        );
        let v6 = assign_capsule(4, "[2001:db8::1]:3478".parse().unwrap());
        assert_eq!(v6[..4], [0x11, 20, 4, 6]);
        assert_eq!(v6[4..20], "2001:db8::1".parse::<std::net::Ipv6Addr>().unwrap().octets());
        assert_eq!(v6[20..], 3478u16.to_be_bytes());
        assert_eq!(datagram_capsule(2, b"ping"), [0, 5, 2, b'p', b'i', b'n', b'g']);
    }

    #[test]
    fn capsules_round_trip_with_their_context_and_unknown_ones_pass_by() {
        let big = vec![7u8; 300];
        let mut buf = vec![0x2a, 3, b'x', b'y', b'z']; // an unknown capsule
        buf.extend(capsule(COMPRESSION_ACK, &[2]));
        buf.extend(datagram_capsule(2, b"ping"));
        buf.extend(datagram_capsule(4, &big));
        buf.extend(capsule(COMPRESSION_CLOSE, &[4]));
        let tail = datagram_capsule(2, b"cut");
        buf.extend_from_slice(&tail[..3]);
        let caps = take_capsules(&mut buf);
        let summary: Vec<(u64, Option<u64>, usize)> = caps.iter().map(|c| (c.kind, c.ctx, c.body.len())).collect();
        assert_eq!(summary, [(0x2a, None, 3), (0x12, Some(2), 0), (0, Some(2), 4), (0, Some(4), 300), (0x13, Some(4), 0)]);
        assert_eq!(caps[2].body, b"ping");
        assert_eq!(buf, tail[..3]);
        buf.extend_from_slice(&tail[3..]);
        assert_eq!(take_capsules(&mut buf), [Capsule { kind: 0, ctx: Some(2), body: b"cut".to_vec() }]);
        assert!(buf.is_empty());
    }

    #[test]
    fn varints_of_every_length() {
        for v in [0u64, 63, 64, 16383, 16384, (1 << 30) - 1, 1 << 30] {
            let mut enc = Vec::new();
            put_varint(&mut enc, v);
            assert_eq!(get_varint(&enc), Some((v, enc.len())));
        }
        assert_eq!(get_varint(&[0x40]), None);
    }

    #[test]
    fn a_101_needs_connect_udp_bind_and_gives_the_public_address() {
        let a = parse_answer(b"HTTP/1.1 101 Switching Protocols\r\nConnect-UDP-Bind: ?1\r\nProxy-Public-Address: \"198.51.100.4:5000\"\r\n\r\n\x12\x01\x02")
            .unwrap()
            .unwrap();
        assert_eq!((a.status, a.rest.clone()), (101, vec![0x12, 1, 2]));
        assert_eq!(opened(&a).unwrap(), Some("198.51.100.4:5000".parse().unwrap()));
        assert!(parse_answer(b"HTTP/1.1 101 Switching").unwrap().is_none());
        for (reply, want) in [
            (&b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: connect-udp\r\n\r\n"[..], "101 without Connect-UDP-Bind"),
            (&b"HTTP/1.1 101 Switching Protocols\r\nConnect-UDP-Bind: ?0\r\n\r\n"[..], "101 without Connect-UDP-Bind"),
            (&b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n"[..], "did not accept the login for UDP (HTTP 407)"),
            (&b"HTTP/1.1 400 Bad Request\r\n\r\n"[..], "does not bind UDP (HTTP 400)"),
            (&b"HTTP/1.1 502 Bad Gateway\r\n\r\n"[..], "answered HTTP 502"),
        ] {
            let err = opened(&parse_answer(reply).unwrap().unwrap()).unwrap_err().to_string();
            assert!(err.contains(want), "{err}");
        }
        assert!(parse_answer(b"SSH-2.0-OpenSSH\r\n\r\n").is_err());
    }

    /// By hand: `SHARDX_TEST_HTTP_PROXY=host:port:user:pass cargo test connect_udp_live -- --nocapture`.
    #[tokio::test]
    async fn connect_udp_live_proxy_relays_stun() {
        let Ok(spec) = std::env::var("SHARDX_TEST_HTTP_PROXY") else {
            eprintln!("skipped: needs SHARDX_TEST_HTTP_PROXY=host:port:user:pass");
            return;
        };
        let p: Vec<&str> = spec.trim().splitn(4, ':').collect();
        let mut e = entry(p[2], p[3], p[0], p[1].parse().unwrap());
        let reach = crate::proxy::probe_udp_reach(&e, 6000, true).await.unwrap();
        eprintln!(
            "live bind: v4 {:?} ms, v6 {:?} ms, {:?}, public {:?}",
            reach.v4_ms, reach.v6_ms, reach.families(), reach.public_address
        );
        assert!(reach.webrtc());
        e.password.push('x');
        let err = crate::proxy::probe_udp_reach(&e, 6000, false).await.unwrap_err().to_string();
        assert!(err.contains("407"), "{err}");
    }
}
