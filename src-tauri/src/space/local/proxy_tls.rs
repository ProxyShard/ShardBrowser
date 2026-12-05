//! TLS to an HTTP proxy on its own port (PROXY_TLS_CLIENT_SPEC §2–3). The certificate chains to a
//! ShardX root under the one-way switch, or, when it does not chain to one at all, to a public root.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, TrustAnchor, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use webpki::{anchor_from_trusted_cert, EndEntityCert, KeyUsage, ALL_VERIFICATION_ALGS};

use super::proxy::{ProxyEntry, ProxyKind, UdpReach};

/// The built-in roots, "ShardX Proxy Root A" (primary) and "ShardX Proxy Root B" (backup), issued 05.12.2026.
const ROOT_PRIMARY_PEM: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIICEDCCAbagAwIBAgIUC6bhP/I+q8ovU8OazyMkPkF630swCgYIKoZIzj0EAwIw\n\
HjEcMBoGA1UEAwwTU2hhcmRYIFByb3h5IFJvb3QgQTAeFw0yNjEyMDQwODMzNTBa\n\
Fw00NjExMzAwODMzNTBaMB4xHDAaBgNVBAMME1NoYXJkWCBQcm94eSBSb290IEEw\n\
WTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARkdo3toaW8axN3yvjnFzN+ARd6kMAl\n\
rA4HVGcOqZthSgbtnBV+NymbHY2Hd4nO8PEcF7RtL33edfYnnGwSEUKNo4HRMIHO\n\
MA4GA1UdDwEB/wQEAwIBBjCBiwYDVR0eAQH/BIGAMH6gfDAKhwgAAAAAAAAAADAi\n\
hyAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAADASghByZWxheS5zaGFy\n\
ZHguY29tMA+CDWRjLnNoYXJkeC5jb20wEIIOaXNwLnNoYXJkeC5jb20wE4IRbW9i\n\
aWxlLnNoYXJkeC5jb20wHQYDVR0OBBYEFHZor5XdFDO4bz+Cpgg4vIKjZ2UqMA8G\n\
A1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIgQj+HXOfttd1lHhIokAk5\n\
1MqKw/sKh9Q3vkl//JV0GIICIQDfuKYQ5HL/UwVQocLlAjkRFxmj8sU9/5+5oqD4\n\
zpUBBQ==\n\
-----END CERTIFICATE-----\n";
const ROOT_BACKUP_PEM: &str = "\
-----BEGIN CERTIFICATE-----\n\
MIICEDCCAbagAwIBAgIUTX8CZTtdPzOQ60Zl0y1ZJa73ckEwCgYIKoZIzj0EAwIw\n\
HjEcMBoGA1UEAwwTU2hhcmRYIFByb3h5IFJvb3QgQjAeFw0yNjEyMDQwODMzNTBa\n\
Fw00NjExMzAwODMzNTBaMB4xHDAaBgNVBAMME1NoYXJkWCBQcm94eSBSb290IEIw\n\
WTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARlDYGwgA1ZNz32GiMJDmXK/WeWk947\n\
AzSzTSls3X/v0a8d8myKUVZCDqkAECzGsCT7cXTQYVlcE+BEeGgNkFfko4HRMIHO\n\
MA4GA1UdDwEB/wQEAwIBBjCBiwYDVR0eAQH/BIGAMH6gfDAKhwgAAAAAAAAAADAi\n\
hyAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAADASghByZWxheS5zaGFy\n\
ZHguY29tMA+CDWRjLnNoYXJkeC5jb20wEIIOaXNwLnNoYXJkeC5jb20wE4IRbW9i\n\
aWxlLnNoYXJkeC5jb20wHQYDVR0OBBYEFNRd7sQQfDTkHEydcJfJ7JKxKTtGMA8G\n\
A1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIhANAza4oAWPPnyTybwyKk\n\
LmNn1E06ecbQvoCKG2pta56WAiBFN31NinEtW11XGyz8xl52SDA+oQ56CtTvHvtk\n\
eNtZRg==\n\
-----END CERTIFICATE-----\n";

/// A PEM file (primary, then backup) that replaces the built-in roots: for the test stand.
pub const ROOTS_ENV: &str = "SHARDX_PROXY_TLS_ROOTS";

/// A proxy without TLS may sit on a ClientHello instead of refusing it: not waited on long.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// The one-way switch, kept between runs and only ever raised.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sticky {
    /// A chain from the backup root was seen: the primary is no longer trusted.
    #[serde(default)]
    pub primary_distrusted: bool,
    /// The highest intermediate generation seen; older ones are refused.
    #[serde(default)]
    pub min_generation: u32,
}

impl Sticky {
    /// Takes in what `seen` raised; true when something changed.
    fn raise(&mut self, seen: &Sticky) -> bool {
        let before = self.clone();
        self.primary_distrusted |= seen.primary_distrusted;
        self.min_generation = self.min_generation.max(seen.min_generation);
        *self != before
    }
}

static STICKY: Mutex<Option<Sticky>> = Mutex::new(None);

fn load_sticky() -> Sticky {
    let path = match crate::store::proxy_tls_sticky_path() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[launcher] proxy TLS: no place for the switch state: {e:#}");
            return Sticky::default();
        }
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            eprintln!("[launcher] proxy TLS: {} unreadable ({e}), starting from zero", path.display());
            Sticky::default()
        }),
        Err(_) => Sticky::default(),
    }
}

/// The switch as this machine has it now.
pub fn sticky() -> Sticky {
    let mut g = STICKY.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(load_sticky).clone()
}

/// Raises the kept switch to `seen` and writes it when it moved.
fn raise_sticky(seen: &Sticky) {
    let mut g = STICKY.lock().unwrap_or_else(|e| e.into_inner());
    let kept = g.get_or_insert_with(load_sticky);
    if !kept.raise(seen) {
        return;
    }
    let write = || -> Result<()> {
        let path = crate::store::proxy_tls_sticky_path()?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(kept)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    };
    if let Err(e) = write() {
        eprintln!("[launcher] proxy TLS: could not keep the switch state: {e:#}");
    }
}

/// `--shardx-proxy-tls-floor=<0|1>,<N>` for the engine.
pub fn floor_arg() -> String {
    let s = sticky();
    format!("--shardx-proxy-tls-floor={},{}", u8::from(s.primary_distrusted), s.min_generation)
}

/// `--shardx-proxy-tls-roots-pem=<base64 of the file>` when the stand's roots are set; the engine reads no paths.
pub fn roots_pem_arg() -> Option<String> {
    use base64::Engine as _;
    let path = std::env::var_os(ROOTS_ENV).filter(|p| !p.is_empty())?;
    match std::fs::read(&path) {
        Ok(pem) => Some(format!("--shardx-proxy-tls-roots-pem={}", base64::engine::general_purpose::STANDARD.encode(pem))),
        Err(e) => {
            eprintln!("[launcher] proxy TLS: {ROOTS_ENV}={} unreadable: {e}", std::path::Path::new(&path).display());
            None
        }
    }
}

/// The ShardX roots in force: primary first; either may be missing.
#[derive(Debug, Clone, Default)]
pub(crate) struct Roots {
    pub primary: Option<CertificateDer<'static>>,
    pub backup: Option<CertificateDer<'static>>,
}

impl Roots {
    pub(crate) fn from_pem(pem: &[u8]) -> Result<Roots> {
        use rustls::pki_types::pem::PemObject as _;
        let mut certs = CertificateDer::pem_slice_iter(pem);
        let primary = certs.next().transpose().context("a root in the PEM is broken")?;
        let backup = certs.next().transpose().context("a root in the PEM is broken")?;
        Ok(Roots { primary, backup })
    }
}

/// The stand's roots from `SHARDX_PROXY_TLS_ROOTS`, else the built-in ones.
pub(crate) fn roots() -> Result<Roots> {
    match std::env::var_os(ROOTS_ENV).filter(|p| !p.is_empty()) {
        Some(path) => {
            let pem = std::fs::read(&path).with_context(|| format!("{ROOTS_ENV}={}", std::path::Path::new(&path).display()))?;
            let r = Roots::from_pem(&pem)?;
            anyhow::ensure!(r.primary.is_some(), "{ROOTS_ENV}: no certificate in the file");
            Ok(r)
        }
        None => Roots::from_pem(format!("{ROOT_PRIMARY_PEM}\n{ROOT_BACKUP_PEM}").as_bytes()),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum VerifyError {
    /// The chain does not lead to a ShardX root at all: a public certificate may do.
    NotOurs,
    /// It leads to one, but fails: expired, another address, outside the zones…
    Chain(String),
    /// From the primary root after the switch to the backup one.
    PrimaryDistrusted,
    /// An intermediate older than one already seen.
    OldGeneration { got: u32, min: u32 },
    /// An intermediate without `G<N>` in its name.
    NoGeneration,
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::NotOurs => f.write_str("the chain leads to no ShardX root"),
            VerifyError::Chain(e) => write!(f, "certificate chain: {e}"),
            VerifyError::PrimaryDistrusted => f.write_str("chain of the primary root after the switch to the backup root"),
            VerifyError::OldGeneration { got, min } => write!(f, "intermediate generation {got} is older than {min}"),
            VerifyError::NoGeneration => f.write_str("intermediate without a generation"),
        }
    }
}

/// `ps_proxy_tls::client::verify`, with "leads to no ShardX root" told apart from "leads there and fails".
pub(crate) fn verify_shardx(
    roots: &Roots,
    chain: &[CertificateDer<'_>],
    server: &ServerName<'_>,
    now: UnixTime,
    sticky: &mut Sticky,
) -> Result<(), VerifyError> {
    let chain_err = |e: webpki::Error| VerifyError::Chain(format!("{e:?}"));
    let (leaf, intermediates) = chain.split_first().ok_or_else(|| VerifyError::Chain("empty chain".into()))?;
    let primary = roots.primary.as_ref().map(anchor_from_trusted_cert).transpose().map_err(chain_err)?;
    let backup = roots.backup.as_ref().map(anchor_from_trusted_cert).transpose().map_err(chain_err)?;
    let all: Vec<TrustAnchor<'_>> = primary.iter().chain(backup.iter()).cloned().collect();
    if all.is_empty() {
        return Err(VerifyError::NotOurs);
    }
    let trusted: Vec<TrustAnchor<'_>> = if sticky.primary_distrusted { backup.iter().cloned().collect() } else { all.clone() };
    let ee = EndEntityCert::try_from(leaf).map_err(chain_err)?;
    let path = match ee.verify_for_usage(ALL_VERIFICATION_ALGS, &trusted, intermediates, now, KeyUsage::server_auth(), None, None) {
        Ok(p) => p,
        Err(e) => {
            let full = if trusted.len() == all.len() {
                Err(e)
            } else {
                ee.verify_for_usage(ALL_VERIFICATION_ALGS, &all, intermediates, now, KeyUsage::server_auth(), None, None).map(|_| ())
            };
            return Err(match full {
                Ok(()) => VerifyError::PrimaryDistrusted,
                Err(webpki::Error::UnknownIssuer) => VerifyError::NotOurs,
                Err(e) => chain_err(e),
            });
        }
    };
    ee.verify_is_valid_for_subject_name(server).map_err(chain_err)?;

    let via_backup = backup
        .as_ref()
        .is_some_and(|b| path.anchor().subject == b.subject && path.anchor().subject_public_key_info == b.subject_public_key_info);
    // The generation is the intermediate's that the root signed: the last one in the path.
    let generation = path
        .intermediate_certificates()
        .next_back()
        .and_then(|c| common_name(c.subject()))
        .and_then(|cn| generation_of(&cn))
        .ok_or(VerifyError::NoGeneration)?;
    if generation < sticky.min_generation {
        return Err(VerifyError::OldGeneration { got: generation, min: sticky.min_generation });
    }
    sticky.min_generation = generation;
    if via_backup {
        sticky.primary_distrusted = true;
    }
    Ok(())
}

/// `ShardX Proxy Intermediate G<N>` → N.
fn generation_of(cn: &str) -> Option<u32> {
    cn.rsplit_once(" G")?.1.parse().ok()
}

/// (tag, content, rest) of the DER element at the front of `buf`.
fn der_next(buf: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = buf.split_first()?;
    let (&l0, rest) = rest.split_first()?;
    let (len, rest) = if l0 < 0x80 {
        (usize::from(l0), rest)
    } else {
        let n = usize::from(l0 & 0x7f);
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        (rest[..n].iter().fold(0usize, |a, b| (a << 8) | usize::from(*b)), &rest[n..])
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// The commonName of a Name's contents (the RDN SETs, without the outer SEQUENCE).
fn common_name(name: &[u8]) -> Option<String> {
    let mut rdns = name;
    while let Some((0x31, set, rest)) = der_next(rdns) {
        rdns = rest;
        let mut atvs = set;
        while let Some((0x30, atv, more)) = der_next(atvs) {
            atvs = more;
            let Some((0x06, oid, value)) = der_next(atv) else { continue };
            if oid == [0x55, 0x04, 0x03] {
                // UTF8String, PrintableString, T61String, IA5String.
                if let Some((0x0c | 0x13 | 0x14 | 0x16, s, _)) = der_next(value) {
                    return std::str::from_utf8(s).ok().map(str::to_string);
                }
            }
        }
    }
    None
}

/// An ordinary web check: a public root, the same address or name.
fn verify_public(chain: &[CertificateDer<'_>], server: &ServerName<'_>, now: UnixTime) -> Result<(), String> {
    let (leaf, intermediates) = chain.split_first().ok_or("empty chain")?;
    let ee = EndEntityCert::try_from(leaf).map_err(|e| format!("{e:?}"))?;
    ee.verify_for_usage(ALL_VERIFICATION_ALGS, webpki_roots::TLS_SERVER_ROOTS, intermediates, now, KeyUsage::server_auth(), None, None)
        .map_err(|e| format!("{e:?}"))?;
    ee.verify_is_valid_for_subject_name(server).map_err(|e| format!("{e:?}"))
}

/// Who vouched for the proxy's certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verified {
    Shardx,
    Public,
}

#[derive(Debug)]
pub(crate) struct Verifier {
    roots: Roots,
    provider: Arc<CryptoProvider>,
    outcome: Mutex<Option<Verified>>,
}

impl Verifier {
    pub(crate) fn new(roots: Roots) -> Verifier {
        Verifier { roots, provider: Arc::new(rustls::crypto::ring::default_provider()), outcome: Mutex::new(None) }
    }

    fn outcome(&self) -> Option<Verified> {
        *self.outcome.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let mut chain = vec![end_entity.clone()];
        chain.extend(intermediates.iter().cloned());
        let mut seen = sticky();
        let verified = match verify_shardx(&self.roots, &chain, server_name, now, &mut seen) {
            Ok(()) => {
                raise_sticky(&seen);
                Verified::Shardx
            }
            Err(VerifyError::NotOurs) => {
                verify_public(&chain, server_name, now)
                    .map_err(|e| rustls::Error::General(format!("the proxy's certificate is neither ShardX's nor a public one: {e}")))?;
                Verified::Public
            }
            // Leads to a ShardX root and fails there: no falling back to public roots.
            Err(e) => return Err(rustls::Error::General(format!("the proxy's certificate was refused: {e}"))),
        };
        *self.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(verified);
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// TLS 1.3 (ShardX servers speak nothing else), 1.2 too for a kind-https proxy of another make; ALPN http/1.1.
fn client_config(verifier: Arc<Verifier>, tls12: bool) -> Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let versions: &[&rustls::SupportedProtocolVersion] =
        if tls12 { &[&rustls::version::TLS13, &rustls::version::TLS12] } else { &[&rustls::version::TLS13] };
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(cfg)
}

/// For reqwest through a kind-https proxy: the proxy and the sites behind it both pass this check.
pub(crate) fn reqwest_tls() -> Result<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Verifier::new(roots()?)))
        .with_no_client_auth())
}

/// An IP goes without SNI (rustls sends none for an address); a gateway's name is the SNI.
fn server_name(host: &str) -> Result<ServerName<'static>> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    ServerName::try_from(host.to_string()).with_context(|| format!("{host} is not a host name or an address"))
}

/// Why a handshake failed, in the operator's words.
fn handshake_error(e: std::io::Error) -> anyhow::Error {
    use std::io::ErrorKind;
    if let Some(r) = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
        return match r {
            rustls::Error::General(msg) => anyhow::anyhow!("{msg}"),
            rustls::Error::InvalidMessage(_) | rustls::Error::InappropriateMessage { .. } | rustls::Error::InappropriateHandshakeMessage { .. } => {
                anyhow::anyhow!("the proxy does not take TLS on this port ({r})")
            }
            other => anyhow::anyhow!("TLS handshake with the proxy failed: {other}"),
        };
    }
    match e.kind() {
        ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => {
            anyhow::anyhow!("the proxy closed the connection on the TLS handshake: it does not take TLS on this port")
        }
        _ => anyhow::anyhow!("TLS handshake with the proxy failed: {e}"),
    }
}

/// TLS to the proxy on its port, checked against `roots`.
pub(crate) async fn connect_with(entry: &ProxyEntry, roots: Roots) -> Result<(TlsStream<TcpStream>, Verified)> {
    let tcp = super::proxy::connect_tcp(entry).await?;
    let verifier = Arc::new(Verifier::new(roots));
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client_config(verifier.clone(), entry.kind == ProxyKind::Https)?));
    let tls = tokio::time::timeout(HANDSHAKE_TIMEOUT, connector.connect(server_name(&entry.host)?, tcp))
        .await
        .context("the proxy did not finish the TLS handshake in 4 s: it may not take TLS on this port")?
        .map_err(handshake_error)?;
    let verified = verifier.outcome().context("the handshake ended without a certificate check")?;
    Ok((tls, verified))
}

/// The proxy check over TLS: the same request as without it, and UDP by bind inside.
#[derive(Debug)]
pub(crate) struct TlsReach {
    /// The HTTP request through the proxy, from the TCP connect on.
    pub ms: u128,
    pub verified: Verified,
    /// UDP bind inside TLS; None when not asked.
    pub udp: Option<Result<UdpReach>>,
}

/// TLS + the request; with `udp`, the bind probe too (`Some(all)`: IPv6 as well).
pub(crate) async fn probe(entry: &ProxyEntry, udp: Option<bool>) -> Result<TlsReach> {
    let roots = roots()?;
    let targets = match udp {
        Some(all) => Some(super::proxy::stun_pair(all).await),
        None => None,
    };
    tokio::time::timeout(super::proxy::TEST_DEADLINE, probe_with(entry, roots, super::proxy::probe_target(), targets))
        .await
        .map_err(|_| anyhow::anyhow!("the proxy did not finish answering over TLS in time"))?
}

pub(crate) async fn probe_with(
    entry: &ProxyEntry,
    roots: Roots,
    (host, port): (String, u16),
    udp_targets: Option<Result<Vec<SocketAddr>>>,
) -> Result<TlsReach> {
    let reach = async {
        let started = tokio::time::Instant::now();
        let (mut tls, verified) = connect_with(entry, roots.clone()).await?;
        super::proxy::http_connect(&mut tls, entry, &host, port).await?;
        anyhow::Ok((started.elapsed().as_millis(), verified))
    };
    let udp = async {
        let targets = udp_targets?;
        Some(
            async {
                let started = tokio::time::Instant::now();
                let (mut tls, _) = connect_with(entry, roots.clone()).await?;
                super::connect_udp::stun_reach(&mut tls, entry, &targets?, started).await
            }
            .await,
        )
    };
    let (reach, udp) = tokio::join!(reach, udp);
    let (ms, verified) = reach?;
    Ok(TlsReach { ms, verified, udp })
}

/// The TLS setting (Settings "TLS for HTTP proxies").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Ask,
    Tls,
    Plain,
}

impl Mode {
    pub fn parse(raw: Option<&str>) -> Mode {
        match raw.map(str::trim) {
            Some("tls") => Mode::Tls,
            Some("plain") => Mode::Plain,
            _ => Mode::Ask,
        }
    }
}

pub fn mode() -> Mode {
    Mode::parse(crate::settings::load().ok().and_then(|s| s.proxy_tls).as_deref())
}

/// Traffic.setProxy's URL under the setting: an `http://` proxy that passes the TLS check goes as `https://`.
/// No one is asked here, so "ask" means TLS.
pub async fn swap_url(raw: &str) -> String {
    let t = raw.trim();
    let Some(rest) = t.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")).map(|_| &t[7..]) else {
        return raw.to_string();
    };
    if mode() == Mode::Plain || !crate::launch::engine_takes_proxy_tls().await {
        return raw.to_string();
    }
    let Some(entry) = super::proxy::parse_single(t).filter(|e| e.kind == ProxyKind::Http) else {
        return raw.to_string();
    };
    match probe(&entry, None).await {
        Ok(_) => format!("https://{rest}"),
        Err(e) => {
            eprintln!("[launcher] proxy swap to {}:{} stays without TLS: {e:#}", entry.host, entry.port);
            raw.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose, SanType};
    use std::net::IpAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const ZONES: [&str; 4] = ["relay.shardx.com", "dc.shardx.com", "isp.shardx.com", "mobile.shardx.com"];

    /// `ps_proxy_tls::ca_params`: a root with Name Constraints, or an intermediate.
    fn ca_params(cn: &str, root: bool) -> CertificateParams {
        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, cn);
        params.distinguished_name = dn;
        params.is_ca = IsCa::Ca(if root { BasicConstraints::Unconstrained } else { BasicConstraints::Constrained(0) });
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        if root {
            let mut permitted = vec![
                rcgen::GeneralSubtree::IpAddress(rcgen::CidrSubnet::V4([0; 4], [0; 4])),
                rcgen::GeneralSubtree::IpAddress(rcgen::CidrSubnet::V6([0; 16], [0; 16])),
            ];
            permitted.extend(ZONES.iter().map(|z| rcgen::GeneralSubtree::DnsName(z.to_string())));
            params.name_constraints = Some(rcgen::NameConstraints { permitted_subtrees: permitted, excluded_subtrees: vec![] });
        }
        params
    }

    pub(crate) struct Ca {
        pub root_der: CertificateDer<'static>,
        issuer: Issuer<'static, KeyPair>,
    }

    pub(crate) fn root(name: &str) -> Ca {
        let key = KeyPair::generate().unwrap();
        let params = ca_params(name, true);
        let cert = params.self_signed(&key).unwrap();
        Ca { root_der: cert.der().clone(), issuer: Issuer::new(params, key) }
    }

    /// Leaf for `ip` under an intermediate of generation `g`, valid or long expired, and the leaf's key.
    pub(crate) fn chain_for(ca: &Ca, g: u32, ip: IpAddr, valid: bool) -> (Vec<CertificateDer<'static>>, Vec<u8>) {
        let ikey = KeyPair::generate().unwrap();
        let inter_params = ca_params(&format!("ShardX Proxy Intermediate G{g}"), false);
        let inter = inter_params.signed_by(&ikey, &ca.issuer).unwrap();
        let inter_issuer = Issuer::new(inter_params, ikey);
        let lkey = KeyPair::generate().unwrap();
        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "proxy");
        params.distinguished_name = dn;
        params.subject_alt_names = vec![SanType::IpAddress(ip)];
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.not_before = rcgen::date_time_ymd(2000, 1, 1);
        params.not_after = if valid { rcgen::date_time_ymd(2100, 1, 1) } else { rcgen::date_time_ymd(2001, 1, 1) };
        let leaf = params.signed_by(&lkey, &inter_issuer).unwrap();
        (vec![leaf.der().clone(), inter.der().clone()], lkey.serialize_der())
    }

    fn chain(ca: &Ca, g: u32, ip: IpAddr) -> Vec<CertificateDer<'static>> {
        chain_for(ca, g, ip, true).0
    }

    #[test]
    fn the_switch_and_generations_follow_the_reference() {
        let (primary, backup) = (root("Primary Root"), root("Backup Root"));
        let roots = Roots { primary: Some(primary.root_der.clone()), backup: Some(backup.root_der.clone()) };
        let ip: IpAddr = "198.51.100.2".parse().unwrap();
        let name = ServerName::IpAddress(ip.into());
        let now = UnixTime::now();
        let mut sticky = Sticky::default();

        verify_shardx(&roots, &chain(&primary, 1, ip), &name, now, &mut sticky).unwrap();
        assert_eq!(sticky, Sticky { primary_distrusted: false, min_generation: 1 });
        let other = ServerName::IpAddress("198.51.100.3".parse::<IpAddr>().unwrap().into());
        assert!(matches!(verify_shardx(&roots, &chain(&primary, 1, ip), &other, now, &mut sticky), Err(VerifyError::Chain(_))));
        // A root that is not ours: a public certificate may still do.
        assert_eq!(verify_shardx(&roots, &chain(&root("Stranger"), 9, ip), &name, now, &mut sticky), Err(VerifyError::NotOurs));

        verify_shardx(&roots, &chain(&primary, 2, ip), &name, now, &mut sticky).unwrap();
        assert_eq!(verify_shardx(&roots, &chain(&primary, 1, ip), &name, now, &mut sticky), Err(VerifyError::OldGeneration { got: 1, min: 2 }));

        verify_shardx(&roots, &chain(&backup, 3, ip), &name, now, &mut sticky).unwrap();
        assert!(sticky.primary_distrusted);
        assert_eq!(verify_shardx(&roots, &chain(&primary, 5, ip), &name, now, &mut sticky), Err(VerifyError::PrimaryDistrusted));
        verify_shardx(&roots, &chain(&backup, 3, ip), &name, now, &mut sticky).unwrap();
    }

    #[test]
    fn an_expired_shardx_leaf_is_refused_not_passed_to_public_roots() {
        let primary = root("Primary Root");
        let roots = Roots { primary: Some(primary.root_der.clone()), backup: None };
        let ip: IpAddr = "198.51.100.2".parse().unwrap();
        let (expired, _) = chain_for(&primary, 1, ip, false);
        let got = verify_shardx(&roots, &expired, &ServerName::IpAddress(ip.into()), UnixTime::now(), &mut Sticky::default());
        assert!(matches!(got, Err(VerifyError::Chain(ref e)) if e.contains("Expired")), "{got:?}");
    }

    #[test]
    fn without_roots_nothing_is_ours() {
        let ip: IpAddr = "198.51.100.2".parse().unwrap();
        let got = verify_shardx(&Roots::default(), &chain(&root("R"), 1, ip), &ServerName::IpAddress(ip.into()), UnixTime::now(), &mut Sticky::default());
        assert_eq!(got, Err(VerifyError::NotOurs));
        // The built-in roots are A and B, in that order.
        let built_in = Roots::from_pem(format!("{ROOT_PRIMARY_PEM}\n{ROOT_BACKUP_PEM}").as_bytes()).unwrap();
        assert!(built_in.primary.is_some() && built_in.backup.is_some());
    }

    #[test]
    fn the_switch_only_goes_up_and_reaches_the_engine() {
        let mut kept = Sticky { primary_distrusted: false, min_generation: 3 };
        assert!(!kept.raise(&Sticky { primary_distrusted: false, min_generation: 2 }));
        assert!(kept.raise(&Sticky { primary_distrusted: true, min_generation: 1 }));
        assert_eq!(kept, Sticky { primary_distrusted: true, min_generation: 3 });
        let _root = crate::store::test_root("proxy_tls_sticky");
        *STICKY.lock().unwrap() = None;
        assert_eq!(floor_arg(), "--shardx-proxy-tls-floor=0,0");
        raise_sticky(&Sticky { primary_distrusted: false, min_generation: 4 });
        let on_disk: Sticky = serde_json::from_str(&std::fs::read_to_string(crate::store::proxy_tls_sticky_path().unwrap()).unwrap()).unwrap();
        assert_eq!(on_disk.min_generation, 4);
        assert_eq!(floor_arg(), "--shardx-proxy-tls-floor=0,4");
        *STICKY.lock().unwrap() = None;
    }

    #[test]
    fn the_generation_is_read_off_the_name() {
        assert_eq!(generation_of("ShardX Proxy Intermediate G12"), Some(12));
        assert_eq!(generation_of("Something else"), None);
        // Off a real intermediate's subject, as the check reads it.
        let ca = root("R");
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let roots = Roots { primary: Some(ca.root_der.clone()), backup: None };
        let mut s = Sticky::default();
        verify_shardx(&roots, &chain(&ca, 7, ip), &ServerName::IpAddress(ip.into()), UnixTime::now(), &mut s).unwrap();
        assert_eq!(s.min_generation, 7);
    }

    #[test]
    fn modes_read_from_the_setting() {
        assert_eq!(Mode::parse(None), Mode::Ask);
        assert_eq!(Mode::parse(Some("tls")), Mode::Tls);
        assert_eq!(Mode::parse(Some("plain")), Mode::Plain);
        assert_eq!(Mode::parse(Some("whatever")), Mode::Ask);
    }

    /// A proxy on 127.0.0.1 speaking TLS with `chain`: CONNECT gets 200, a bind request a bind tunnel.
    pub(crate) async fn tls_proxy(chain: Vec<CertificateDer<'static>>, key: Vec<u8>) -> u16 {
        let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, rustls::pki_types::PrivateKeyDer::Pkcs8(key.into()))
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut chunk).await {
                            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
                            _ => return,
                        }
                    }
                    if buf.starts_with(b"CONNECT ") {
                        let _ = tls.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await;
                        let _ = tls.flush().await;
                        let _ = tls.read(&mut chunk).await;
                    } else {
                        super::super::connect_udp::tests::serve_bind(tls, buf, &[2, 4], &[]).await;
                    }
                });
            }
        });
        port
    }

    fn local(port: u16) -> ProxyEntry {
        serde_json::from_value(serde_json::json!({ "name": "t", "kind": "http", "host": "127.0.0.1", "port": port, "username": "u", "password": "p" })).unwrap()
    }

    fn stun_pair() -> Option<Result<Vec<SocketAddr>>> {
        Some(Ok(vec!["192.0.2.1:3478".parse().unwrap(), "[2001:db8::1]:3478".parse().unwrap()]))
    }

    #[tokio::test]
    async fn a_shardx_proxy_passes_with_the_request_and_udp_inside() {
        let _root = crate::store::test_root("proxy_tls_probe");
        let ca = root("Test Root");
        let (chain, key) = chain_for(&ca, 1, "127.0.0.1".parse().unwrap(), true);
        let port = tls_proxy(chain, key).await;
        let roots = Roots { primary: Some(ca.root_der.clone()), backup: None };
        let r = probe_with(&local(port), roots, ("example.com".into(), 443), stun_pair()).await.unwrap();
        assert_eq!(r.verified, Verified::Shardx);
        let udp = r.udp.unwrap().unwrap();
        assert!(udp.v4_ms.is_some() && udp.v6_ms.is_some());
        assert!(sticky().min_generation >= 1);
        *STICKY.lock().unwrap() = None;
    }

    #[tokio::test]
    async fn a_certificate_for_another_address_is_refused() {
        let _root = crate::store::test_root("proxy_tls_other_ip");
        let ca = root("Test Root");
        let (chain, key) = chain_for(&ca, 1, "127.0.0.2".parse().unwrap(), true);
        let port = tls_proxy(chain, key).await;
        let roots = Roots { primary: Some(ca.root_der.clone()), backup: None };
        let err = probe_with(&local(port), roots, ("example.com".into(), 443), None).await.unwrap_err().to_string();
        assert!(err.contains("refused"), "{err}");
        *STICKY.lock().unwrap() = None;
    }

    #[tokio::test]
    async fn a_foreign_certificate_is_checked_against_public_roots() {
        let _root = crate::store::test_root("proxy_tls_foreign");
        let stranger = root("Stranger");
        let (chain, key) = chain_for(&stranger, 1, "127.0.0.1".parse().unwrap(), true);
        let port = tls_proxy(chain, key).await;
        let roots = Roots { primary: Some(root("Ours").root_der.clone()), backup: None };
        let err = probe_with(&local(port), roots, ("example.com".into(), 443), None).await.unwrap_err().to_string();
        assert!(err.contains("neither ShardX's nor a public one"), "{err}");
        *STICKY.lock().unwrap() = None;
    }

    #[tokio::test]
    async fn a_swapped_in_proxy_goes_with_tls_only_when_it_passes() {
        let _root = crate::store::test_root("proxy_tls_swap");
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        for url in [format!("http://u:p@127.0.0.1:{port}"), format!("socks5://u:p@127.0.0.1:{port}"), "https://u:p@127.0.0.1:1".to_string()] {
            assert_eq!(swap_url(&url).await, url);
        }
        *STICKY.lock().unwrap() = None;
    }

    #[tokio::test]
    async fn a_proxy_without_tls_says_so() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let mut b = [0u8; 1024];
                let _ = tcp.read(&mut b).await;
                let _ = tcp.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n").await;
            }
        });
        let err = probe_with(&local(port), Roots::default(), ("example.com".into(), 443), None).await.unwrap_err().to_string();
        assert!(err.contains("does not take TLS"), "{err}");
    }

    #[tokio::test]
    #[ignore = "needs SHARDX_TEST_TLS_PROXY=host:port:user:pass (SHARDX_PROXY_TLS_ROOTS for a stand)"]
    async fn a_live_tls_proxy_passes() {
        let root = crate::store::test_root("proxy_tls_live");
        let spec = std::env::var("SHARDX_TEST_TLS_PROXY").unwrap();
        let p: Vec<&str> = spec.splitn(4, ':').collect();
        let mut e = local(p[1].parse().unwrap());
        e.host = p[0].into();
        e.username = p[2].into();
        e.password = p[3].into();
        let r = probe(&e, Some(true)).await.unwrap();
        eprintln!("live TLS: {} ms, {:?}, udp {:?}", r.ms, r.verified, r.udp.as_ref().map(|u| u.as_ref().map(|u| u.families())));
        assert_eq!(r.verified, Verified::Shardx);
        assert!(r.udp.unwrap().unwrap().webrtc());
        eprintln!("switch after: {:?}", sticky());
        let url = format!("http://{}:{}@{}:{}", e.username, e.password, e.host, e.port);
        assert_eq!(swap_url(&url).await, url, "no engine that checks the ShardX roots, no TLS");
        let engine = root.path.join("engine");
        std::fs::write(&engine, b"...shardx-proxy-tls-floor...").unwrap();
        let mut s = crate::settings::load().unwrap();
        s.browser_path = Some(engine.display().to_string());
        crate::settings::save(&s).unwrap();
        assert_eq!(swap_url(&url).await, format!("https://{}", &url[7..]), "a swapped-in proxy follows the setting");
        e.password.push('x');
        let err = probe(&e, None).await.unwrap_err().to_string();
        assert!(err.contains("407"), "{err}");
    }

    #[tokio::test]
    #[ignore = "needs SHARDX_TEST_TLS_PROXY=host:port:user:pass (SHARDX_PROXY_TLS_ROOTS for a stand)"]
    async fn a_live_proxy_test_reads_tls_for_http_and_https() {
        let _root = crate::store::test_root("proxy_tls_live_measure");
        let spec = std::env::var("SHARDX_TEST_TLS_PROXY").unwrap();
        let p: Vec<&str> = spec.splitn(4, ':').collect();
        let mut e = local(p[1].parse().unwrap());
        e.host = p[0].into();
        e.username = p[2].into();
        e.password = p[3].into();
        let http = super::super::proxy::measure(&e).await;
        eprintln!("http: tcp {:?} udp {:?} tls {:?} tls_udp {:?} {:?} ip {} err {:?}", http.tcp_ms, http.udp_ms, http.tls_ms, http.tls_udp_ms, http.tls_udp_families, http.ip, http.tls_error);
        assert!(http.tcp_ms.is_some() && http.udp_ms.is_some() && http.tls_ms.is_some() && http.tls_udp_ms.is_some());
        e.kind = ProxyKind::Https;
        let https = super::super::proxy::measure(&e).await;
        eprintln!("https: tcp {:?} udp {:?} tls {:?} ip {} geo {:?}", https.tcp_ms, https.udp_ms, https.tls_ms, https.ip, https.geo_error);
        assert!(https.tls_ms.is_some() && https.udp_ms.is_some());
        assert_eq!(https.ip, http.ip, "the geo request went through the TLS proxy too");
    }
}
