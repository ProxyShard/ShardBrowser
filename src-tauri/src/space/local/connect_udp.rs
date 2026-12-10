//! UDP through an HTTP proxy: bound UDP proxying (draft-ietf-masque-connect-udp-listen-16) over HTTP/1.1.
//! One tunnel for any number of targets: each gets a context by COMPRESSION_ASSIGN, datagrams go as DATAGRAM capsules.

use std::net::{IpAddr, SocketAddr};

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{timeout, timeout_at, Duration, Instant};

use super::proxy::{ProxyEntry, UdpReach};

const STEP_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_HEAD: usize = 16 * 1024;
/// Any target: the request names none, every target is a context of its own.
pub(crate) const BIND_PATH: &str = "/.well-known/masque/udp/%2A/%2A/";

const CAPSULE_DATAGRAM: u64 = 0;
const COMPRESSION_ASSIGN: u64 = 0x11;
const COMPRESSION_ACK: u64 = 0x12;
const COMPRESSION_CLOSE: u64 = 0x13;

pub(crate) fn request(entry: &ProxyEntry) -> String {
    use base64::Engine as _;
    let authority = if entry.host.contains(':') { format!("[{}]:{}", entry.host, entry.port) } else { format!("{}:{}", entry.host, entry.port) };
    let mut req = format!(
        "GET {BIND_PATH} HTTP/1.1\r\nHost: {authority}\r\nConnection: Upgrade\r\nUpgrade: connect-udp\r\nCapsule-Protocol: ?1\r\nConnect-UDP-Bind: ?1\r\n"
    );
    if !entry.username.is_empty() || !entry.password.is_empty() {
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", entry.username, entry.password));
        req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    req.push_str("\r\n");
    req
}

fn put_varint(out: &mut Vec<u8>, v: u64) {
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
fn get_varint(buf: &[u8]) -> Option<(u64, usize)> {
    let first = *buf.first()?;
    let len = 1usize << (first >> 6);
    if buf.len() < len {
        return None;
    }
    let v = buf[1..len].iter().fold(u64::from(first & 0x3f), |v, b| (v << 8) | u64::from(*b));
    Some((v, len))
}

fn capsule(kind: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 10);
    put_varint(&mut out, kind);
    put_varint(&mut out, body.len() as u64);
    out.extend_from_slice(body);
    out
}

/// A compressed context `id` for one target: IP version, address, port.
pub(crate) fn assign_capsule(id: u64, dst: SocketAddr) -> Vec<u8> {
    let mut body = Vec::with_capacity(27);
    put_varint(&mut body, id);
    match dst.ip() {
        IpAddr::V4(ip) => {
            body.push(4);
            body.extend_from_slice(&ip.octets());
        }
        IpAddr::V6(ip) => {
            body.push(6);
            body.extend_from_slice(&ip.octets());
        }
    }
    body.extend_from_slice(&dst.port().to_be_bytes());
    capsule(COMPRESSION_ASSIGN, &body)
}

pub(crate) fn datagram_capsule(id: u64, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(payload.len() + 8);
    put_varint(&mut body, id);
    body.extend_from_slice(payload);
    capsule(CAPSULE_DATAGRAM, &body)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Capsule {
    Datagram(u64, Vec<u8>),
    Ack(u64),
    Close(u64),
}

/// Takes the complete capsules off the front of `buf`; unknown types are skipped (RFC 9297).
pub(crate) fn take_capsules(buf: &mut Vec<u8>) -> Vec<Capsule> {
    let mut out = Vec::new();
    let mut used = 0;
    loop {
        let Some((kind, a)) = get_varint(&buf[used..]) else { break };
        let Some((len, b)) = get_varint(&buf[used + a..]) else { break };
        let Ok(len) = usize::try_from(len) else { break };
        let start = used + a + b;
        if buf.len() < start.saturating_add(len) {
            break;
        }
        let body = &buf[start..start + len];
        if let Some((id, c)) = get_varint(body) {
            match kind {
                CAPSULE_DATAGRAM => out.push(Capsule::Datagram(id, body[c..].to_vec())),
                COMPRESSION_ACK => out.push(Capsule::Ack(id)),
                COMPRESSION_CLOSE => out.push(Capsule::Close(id)),
                _ => {}
            }
        }
        used = start + len;
    }
    buf.drain(..used);
    out
}

/// The answer to the bind request: the tunnel's outside address and the bytes that followed the head.
#[derive(Debug)]
pub(crate) struct Opened {
    pub public: Option<SocketAddr>,
    pub rest: Vec<u8>,
}

fn header<'a>(head: &'a str, name: &str) -> Vec<&'a str> {
    head.lines()
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .filter(|(n, _)| n.trim().eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .collect()
}

/// A structured-field Boolean true: one field line, `?1`, parameters ignored.
fn sf_true(head: &str, name: &str) -> bool {
    matches!(header(head, name)[..], [v] if v.split(';').next().is_some_and(|i| i.trim() == "?1"))
}

/// `"ip:port"` (an sf-string), IPv6 in brackets.
fn public_address(head: &str) -> Option<SocketAddr> {
    let v = *header(head, "proxy-public-address").first()?;
    v.trim_matches('"').parse().ok()
}

/// Sends `out` (the request, and capsules that may follow it at once) and reads the answer head.
pub(crate) async fn open<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, out: &[u8]) -> Result<Opened> {
    stream.write_all(out).await?;
    stream.flush().await?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD {
            bail!("the proxy answered the UDP request with an oversized head");
        }
        let n = timeout(STEP_TIMEOUT, stream.read(&mut chunk)).await.context("no answer to the UDP request")??;
        if n == 0 {
            bail!("the proxy closed the connection instead of answering the UDP request");
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .context("the proxy's answer to the UDP request is not HTTP")?;
    match status {
        101 if sf_true(&head, "connect-udp-bind") => Ok(Opened { public: public_address(&head), rest: buf[end + 4..].to_vec() }),
        101 => bail!("the proxy opened UDP without Connect-UDP-Bind: it relays one target per tunnel, which the browser does not use"),
        407 => bail!("the proxy did not accept the login for UDP (HTTP 407)"),
        400 => bail!("the proxy does not relay UDP by bind (HTTP 400): an older TunnelMate or another server"),
        other => bail!("the proxy does not relay UDP: the bind request answered HTTP {other}"),
    }
}

/// A STUN Binding Request (RFC 5389) and its transaction id.
pub(crate) fn stun_request() -> ([u8; 12], Vec<u8>) {
    let mut txid = [0u8; 12];
    txid.copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..12]);
    let mut req = vec![0x00u8, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42];
    req.extend_from_slice(&txid);
    (txid, req)
}

/// A STUN Binding Success for `txid`.
pub(crate) fn stun_success(d: &[u8], txid: &[u8; 12]) -> bool {
    d.len() >= 20 && d[..2] == [0x01, 0x01] && d[4..8] == [0x21, 0x12, 0xA4, 0x42] && d[8..20] == txid[..]
}

/// One tunnel over `stream` to every STUN server in `targets`, a context each (2, 4, …); times from `started`.
pub(crate) async fn stun_reach<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    entry: &ProxyEntry,
    targets: &[SocketAddr],
    started: Instant,
) -> Result<UdpReach> {
    if targets.is_empty() {
        bail!("could not resolve a STUN server to probe UDP with");
    }
    // (context, v6, txid, datagram capsule)
    let asks: Vec<(u64, bool, [u8; 12], Vec<u8>)> = targets
        .iter()
        .enumerate()
        .map(|(i, dst)| {
            let id = 2 + 2 * i as u64;
            let (txid, req) = stun_request();
            (id, dst.is_ipv6(), txid, datagram_capsule(id, &req))
        })
        .collect();
    // The contexts and the first datagrams go right behind the request, without waiting for 101 or ACK.
    let mut out = request(entry).into_bytes();
    for ((id, _, _, dgram), dst) in asks.iter().zip(targets) {
        out.extend(assign_capsule(*id, *dst));
        out.extend_from_slice(dgram);
    }
    let opened = open(stream, &out).await?;
    let mut inbox = opened.rest;

    let mut got: Vec<Option<u128>> = vec![None; asks.len()];
    let mut closed = vec![false; asks.len()];
    let sent = Instant::now();
    let mut resend_at = Some(sent + Duration::from_millis(1200));
    let mut end = sent + Duration::from_millis(3000);
    let mut chunk = [0u8; 4096];
    let settled = |got: &[Option<u128>], closed: &[bool]| got.iter().zip(closed).all(|(g, c)| g.is_some() || *c);
    loop {
        for c in take_capsules(&mut inbox) {
            let (id, answer) = match c {
                Capsule::Datagram(id, d) => (id, Some(d)),
                Capsule::Close(id) => (id, None),
                Capsule::Ack(_) => continue,
            };
            let Some(i) = asks.iter().position(|a| a.0 == id) else { continue };
            match answer {
                None => closed[i] = true,
                Some(d) if got[i].is_none() && stun_success(&d, &asks[i].2) => {
                    got[i] = Some(started.elapsed().as_millis());
                    // After IPv4, IPv6 gets as long again (800 ms at least); IPv6 never shortens IPv4's wait (#226).
                    if !asks[i].1 {
                        let now = Instant::now();
                        end = end.min(now + (now - sent).max(Duration::from_millis(800)));
                    }
                }
                Some(_) => {}
            }
        }
        if settled(&got, &closed) {
            break;
        }
        let wake = resend_at.map_or(end, |r| r.min(end));
        match timeout_at(wake, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => bail!("the proxy closed the UDP tunnel"),
            Ok(Ok(n)) => inbox.extend_from_slice(&chunk[..n]),
            Ok(Err(e)) => return Err(e.into()),
            Err(_) if Instant::now() >= end => break,
            Err(_) => {
                resend_at = None;
                for (((_, _, _, dgram), g), c) in asks.iter().zip(&got).zip(&closed) {
                    if g.is_none() && !c {
                        stream.write_all(dgram).await?;
                    }
                }
                stream.flush().await?;
            }
        }
    }
    let mut reach = UdpReach::default();
    for ((_, v6, _, _), ms) in asks.iter().zip(&got) {
        if *v6 {
            reach.v6_ms = *ms;
        } else {
            reach.v4_ms = *ms;
        }
    }
    if reach.ms().is_none() {
        if closed.iter().all(|c| *c) {
            bail!("the proxy refused to relay UDP to the STUN server (COMPRESSION_CLOSE)");
        }
        bail!("no UDP came back through the proxy's bind tunnel");
    }
    if let Some(public) = opened.public {
        eprintln!("[launcher] UDP bind through {}:{} goes out from {public}", entry.host, entry.port);
    }
    Ok(reach)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn entry(user: &str, pass: &str) -> ProxyEntry {
        serde_json::from_value(serde_json::json!({
            "name": "t", "kind": "http", "host": "127.0.0.1", "port": 1, "username": user, "password": pass
        }))
        .unwrap()
    }

    #[test]
    fn the_request_asks_for_bind_with_the_login_as_basic() {
        let with = request(&entry("u", "p"));
        assert!(with.starts_with("GET /.well-known/masque/udp/%2A/%2A/ HTTP/1.1\r\nHost: 127.0.0.1:1\r\n"));
        assert!(with.contains("Upgrade: connect-udp\r\n") && with.contains("Capsule-Protocol: ?1\r\n"));
        assert!(with.contains("Connect-UDP-Bind: ?1\r\n"));
        assert!(with.contains("Proxy-Authorization: Basic dTpw\r\n") && with.ends_with("\r\n\r\n"));
        assert!(!request(&entry("", "")).contains("Proxy-Authorization"));
    }

    #[test]
    fn an_assign_carries_the_family_address_and_port() {
        let v4 = assign_capsule(2, "192.0.2.7:3478".parse().unwrap());
        assert_eq!(v4, [0x11, 8, 2, 4, 192, 0, 2, 7, 0x0d, 0x96]);
        let v6 = assign_capsule(4, "[2001:db8::1]:19302".parse().unwrap());
        assert_eq!(v6[..4], [0x11, 20, 4, 6]);
        assert_eq!(v6[4..20], "2001:db8::1".parse::<std::net::Ipv6Addr>().unwrap().octets());
        assert_eq!(v6[20..], 19302u16.to_be_bytes());
    }

    #[test]
    fn capsules_round_trip_and_unknown_ones_are_skipped() {
        let big = vec![7u8; 300];
        let mut buf = vec![0x2a, 3, b'x', b'y', b'z']; // an unknown capsule
        buf.extend([0x12, 1, 2]); // ACK 2
        buf.extend(datagram_capsule(2, b"ping"));
        buf.extend(datagram_capsule(4, &big));
        buf.extend([0x13, 1, 4]); // CLOSE 4
        let tail = datagram_capsule(2, b"cut");
        buf.extend_from_slice(&tail[..3]);
        assert_eq!(
            take_capsules(&mut buf),
            vec![Capsule::Ack(2), Capsule::Datagram(2, b"ping".to_vec()), Capsule::Datagram(4, big), Capsule::Close(4)]
        );
        assert_eq!(buf, tail[..3]);
        buf.extend_from_slice(&tail[3..]);
        assert_eq!(take_capsules(&mut buf), vec![Capsule::Datagram(2, b"cut".to_vec())]);
        assert!(buf.is_empty());
    }

    async fn answer_with(answer: &'static [u8]) -> Result<Opened> {
        let (mut a, mut b) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            let _ = b.read(&mut buf).await;
            b.write_all(answer).await.unwrap();
        });
        open(&mut a, b"GET / HTTP/1.1\r\n\r\n").await
    }

    #[tokio::test]
    async fn only_a_101_with_bind_opens_and_anything_else_says_why() {
        let ok = answer_with(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: connect-udp\r\nconnect-udp-bind: ?1\r\nproxy-public-address: \"203.0.113.9:40000\"\r\n\r\n\x12\x01\x02",
        )
        .await
        .unwrap();
        assert_eq!(ok.public, Some("203.0.113.9:40000".parse().unwrap()));
        let mut rest = ok.rest;
        assert_eq!(take_capsules(&mut rest), vec![Capsule::Ack(2)]);

        for (answer, want) in [
            (&b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: connect-udp\r\n\r\n"[..], "without Connect-UDP-Bind"),
            (&b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n"[..], "407"),
            (&b"HTTP/1.1 400 Bad Request\r\n\r\n"[..], "HTTP 400"),
            (&b"HTTP/1.1 403 Forbidden\r\n\r\n"[..], "HTTP 403"),
        ] {
            let err = answer_with(answer).await.unwrap_err().to_string();
            assert!(err.contains(want), "{err}");
        }
    }

    /// (type, context id, rest of the body) of the client's complete capsules.
    fn parse_client(buf: &mut Vec<u8>) -> Vec<(u64, u64, Vec<u8>)> {
        let mut out = Vec::new();
        loop {
            let Some((kind, a)) = get_varint(buf) else { break };
            let Some((len, b)) = get_varint(&buf[a..]) else { break };
            let len = len as usize;
            if buf.len() < a + b + len {
                break;
            }
            let body: Vec<u8> = buf[a + b..a + b + len].to_vec();
            buf.drain(..a + b + len);
            let (id, c) = get_varint(&body).unwrap();
            out.push((kind, id, body[c..].to_vec()));
        }
        out
    }

    /// A bind proxy over `io` (`buf`: what was read of it already): ACKs every context but those in
    /// `refuse` (CLOSE), answers STUN in `answer`.
    pub(crate) async fn serve_bind<S: AsyncRead + AsyncWrite + Unpin>(mut io: S, mut buf: Vec<u8>, answer: &[u64], refuse: &[u64]) {
        let mut chunk = [0u8; 4096];
        let end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            match io.read(&mut chunk).await {
                Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                _ => return,
            }
        };
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        assert!(head.contains("Connect-UDP-Bind: ?1"), "{head}");
        buf.drain(..end + 4);
        let _ = io
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\nconnect-udp-bind: ?1\r\nproxy-public-address: \"[2001:db8::9]:5\"\r\n\r\n")
            .await;
        let mut open: Vec<u64> = Vec::new();
        loop {
            for (kind, id, d) in parse_client(&mut buf) {
                match kind {
                    0x11 => {
                        let close = refuse.contains(&id);
                        if !close {
                            open.push(id);
                        }
                        let _ = io.write_all(&[if close { 0x13 } else { 0x12 }, 1, id as u8]).await;
                    }
                    0 if answer.contains(&id) && open.contains(&id) && d.len() >= 20 => {
                        let mut ok = vec![0x01, 0x01, 0, 0];
                        ok.extend_from_slice(&d[4..20]);
                        let _ = io.write_all(&datagram_capsule(id, &ok)).await;
                    }
                    _ => {}
                }
            }
            let _ = io.flush().await;
            match io.read(&mut chunk).await {
                Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                _ => return,
            }
        }
    }

    fn fake_bind(answer: &'static [u64], refuse: &'static [u64]) -> tokio::io::DuplexStream {
        let (a, b) = tokio::io::duplex(1 << 16);
        tokio::spawn(serve_bind(b, Vec::new(), answer, refuse));
        a
    }

    fn stun_pair() -> Vec<SocketAddr> {
        vec!["192.0.2.1:3478".parse().unwrap(), "[2001:db8::1]:3478".parse().unwrap()]
    }

    #[tokio::test]
    async fn one_tunnel_carries_both_families() {
        let mut s = fake_bind(&[2, 4], &[]);
        let r = stun_reach(&mut s, &entry("u", "p"), &stun_pair(), Instant::now()).await.unwrap();
        assert!(r.v4_ms.is_some() && r.v6_ms.is_some());
    }

    #[tokio::test]
    async fn a_closed_context_is_that_family_refused() {
        let mut s = fake_bind(&[2], &[4]);
        let r = stun_reach(&mut s, &entry("u", "p"), &stun_pair(), Instant::now()).await.unwrap();
        assert!(r.v4_ms.is_some() && r.v6_ms.is_none());

        let mut s = fake_bind(&[], &[2, 4]);
        let err = stun_reach(&mut s, &entry("u", "p"), &stun_pair(), Instant::now()).await.unwrap_err().to_string();
        assert!(err.contains("COMPRESSION_CLOSE"), "{err}");
    }

    #[tokio::test]
    #[ignore = "needs SHARDX_TEST_HTTP_PROXY=host:port:user:pass"]
    async fn a_live_proxy_relays_stun() {
        let _root = crate::store::test_root("connect_udp_live");
        let spec = std::env::var("SHARDX_TEST_HTTP_PROXY").unwrap();
        let p: Vec<&str> = spec.splitn(4, ':').collect();
        let mut e = entry(p[2], p[3]);
        e.host = p[0].into();
        e.port = p[1].parse().unwrap();
        let reach = super::super::proxy::probe_udp_reach(&e, true).await.unwrap();
        eprintln!("live UDP bind: {:?} ms, {:?}", reach.ms(), reach.families());
        assert!(reach.webrtc());
        e.password.push('x');
        let err = super::super::proxy::probe_udp_reach(&e, false).await.unwrap_err().to_string();
        assert!(err.contains("407"), "{err}");
    }
}
