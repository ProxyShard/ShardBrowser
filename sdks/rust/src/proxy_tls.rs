//! TLS to an HTTP proxy on its own port, and the check of its certificate (CONTRACT §2).
//!
//! The proxy (TunnelMate) answers TLS on the same port as plain HTTP: it tells them apart by the
//! first byte. TLS 1.3 only, no SNI for an IP, ALPN http/1.1 (the probe speaks nothing else),
//! `TCP_NODELAY`.
//!
//! The certificate passes when its chain leads to one of the two ShardX roots (primary, backup),
//! the leaf names the IP or host we connected to, it is in date and for serverAuth; on top, the
//! irreversible switch of `ps_proxy_tls::client` (proxyshard-platform), which [`verify`] follows:
//!
//! * a chain from the backup root → the primary is distrusted from then on;
//! * the intermediate under the root is "ShardX Proxy Intermediate G<N>" → no generation below the
//!   highest N seen is accepted.
//!
//! Both are kept in `proxy_tls_sticky.json` in the SDK's data folder and only ever go up. A chain
//! that does not lead to a ShardX root at all (someone else's proxy with a public certificate) is
//! checked against the public roots (webpki-roots) for the same IP or name; a chain that leads to a
//! ShardX root but fails (expired, another IP, an old generation, the primary after the switch) is
//! refused, with no second try.

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, TrustAnchor, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use webpki::{anchor_from_trusted_cert, EndEntityCert, KeyUsage, ALL_VERIFICATION_ALGS};

/// The two public ShardX roots, PEM: primary ("ShardX Proxy Root A", SHA-256 A2:06:B8:58…29:B7),
/// then backup ("ShardX Proxy Root B", A1:AA:EC:B1…E8:E2). Public, not secret; used only for the
/// connection to the proxy, never put in a system store. `SHARDX_PROXY_TLS_ROOTS` replaces them.
pub const EMBEDDED_ROOTS: [&str; 2] = [
    // primary
    "-----BEGIN CERTIFICATE-----
MIICEDCCAbagAwIBAgIUC6bhP/I+q8ovU8OazyMkPkF630swCgYIKoZIzj0EAwIw
HjEcMBoGA1UEAwwTU2hhcmRYIFByb3h5IFJvb3QgQTAeFw0yNjEyMDQwODMzNTBa
Fw00NjExMzAwODMzNTBaMB4xHDAaBgNVBAMME1NoYXJkWCBQcm94eSBSb290IEEw
WTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARkdo3toaW8axN3yvjnFzN+ARd6kMAl
rA4HVGcOqZthSgbtnBV+NymbHY2Hd4nO8PEcF7RtL33edfYnnGwSEUKNo4HRMIHO
MA4GA1UdDwEB/wQEAwIBBjCBiwYDVR0eAQH/BIGAMH6gfDAKhwgAAAAAAAAAADAi
hyAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAADASghByZWxheS5zaGFy
ZHguY29tMA+CDWRjLnNoYXJkeC5jb20wEIIOaXNwLnNoYXJkeC5jb20wE4IRbW9i
aWxlLnNoYXJkeC5jb20wHQYDVR0OBBYEFHZor5XdFDO4bz+Cpgg4vIKjZ2UqMA8G
A1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIgQj+HXOfttd1lHhIokAk5
1MqKw/sKh9Q3vkl//JV0GIICIQDfuKYQ5HL/UwVQocLlAjkRFxmj8sU9/5+5oqD4
zpUBBQ==
-----END CERTIFICATE-----
",
    // backup
    "-----BEGIN CERTIFICATE-----
MIICEDCCAbagAwIBAgIUTX8CZTtdPzOQ60Zl0y1ZJa73ckEwCgYIKoZIzj0EAwIw
HjEcMBoGA1UEAwwTU2hhcmRYIFByb3h5IFJvb3QgQjAeFw0yNjEyMDQwODMzNTBa
Fw00NjExMzAwODMzNTBaMB4xHDAaBgNVBAMME1NoYXJkWCBQcm94eSBSb290IEIw
WTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARlDYGwgA1ZNz32GiMJDmXK/WeWk947
AzSzTSls3X/v0a8d8myKUVZCDqkAECzGsCT7cXTQYVlcE+BEeGgNkFfko4HRMIHO
MA4GA1UdDwEB/wQEAwIBBjCBiwYDVR0eAQH/BIGAMH6gfDAKhwgAAAAAAAAAADAi
hyAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAADASghByZWxheS5zaGFy
ZHguY29tMA+CDWRjLnNoYXJkeC5jb20wEIIOaXNwLnNoYXJkeC5jb20wE4IRbW9i
aWxlLnNoYXJkeC5jb20wHQYDVR0OBBYEFNRd7sQQfDTkHEydcJfJ7JKxKTtGMA8G
A1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIhANAza4oAWPPnyTybwyKk
LmNn1E06ecbQvoCKG2pta56WAiBFN31NinEtW11XGyz8xl52SDA+oQ56CtTvHvtk
eNtZRg==
-----END CERTIFICATE-----
",
];
/// Path to a PEM file (primary, then backup) that replaces the embedded roots; the stand's test CA.
pub const ROOTS_ENV: &str = "SHARDX_PROXY_TLS_ROOTS";
pub const STICKY_FILE: &str = "proxy_tls_sticky.json";

/// Whose root the proxy's chain led to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsTrust {
    /// One of the ShardX roots, with the sticky rules applied.
    ShardX,
    /// A public root: someone else's proxy with a public certificate.
    Public,
}

impl TlsTrust {
    pub fn as_str(self) -> &'static str {
        match self {
            TlsTrust::ShardX => "shardx",
            TlsTrust::Public => "public",
        }
    }
}

/// What the client remembers between connections (`ps_proxy_tls::client::Sticky`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sticky {
    /// Saw the backup root: the primary is not trusted any more.
    #[serde(default)]
    pub primary_distrusted: bool,
    /// The highest intermediate generation seen.
    #[serde(default)]
    pub min_generation: u32,
}

impl Sticky {
    /// Only up: once distrusted, always; the highest generation seen.
    pub fn merged(self, other: Sticky) -> Sticky {
        Sticky {
            primary_distrusted: self.primary_distrusted || other.primary_distrusted,
            min_generation: self.min_generation.max(other.min_generation),
        }
    }

    /// `--shardx-proxy-tls-floor=<0|1>,<N>` for the engine.
    pub fn floor_arg(&self) -> String {
        format!("--shardx-proxy-tls-floor={},{}", u8::from(self.primary_distrusted), self.min_generation)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum VerifyError {
    /// The chain does not lead to a trusted root, the certificate is not for this address, expired…
    Chain(String),
    /// A chain of the primary root after the switch to the backup root.
    PrimaryDistrusted,
    /// The intermediate is older than one already seen.
    OldGeneration { got: u32, min: u32 },
    /// The intermediate has no generation in its name.
    NoGeneration,
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::Chain(e) => write!(f, "certificate of the proxy: {e}"),
            VerifyError::PrimaryDistrusted => {
                f.write_str("certificate of the proxy: chain of the primary root after the switch to the backup root")
            }
            VerifyError::OldGeneration { got, min } => write!(f, "intermediate generation {got} is older than {min}"),
            VerifyError::NoGeneration => f.write_str("intermediate without a generation"),
        }
    }
}

impl std::error::Error for VerifyError {}

/// The ShardX roots, DER: primary, then backup (None with a one-root file, as on a stand).
#[derive(Debug, Clone)]
pub struct Roots {
    pub primary: CertificateDer<'static>,
    pub backup: Option<CertificateDer<'static>>,
}

/// The ShardX roots: `SHARDX_PROXY_TLS_ROOTS` when set, else the embedded ones; None when empty.
pub fn load_roots() -> Result<Option<Roots>> {
    let ders: Vec<CertificateDer<'static>> = match std::env::var_os(ROOTS_ENV) {
        Some(path) => {
            let pem = std::fs::read(&path).with_context(|| format!("{ROOTS_ENV}={}", Path::new(&path).display()))?;
            let ders = pem_certificates(&pem)?;
            if !(1..=2).contains(&ders.len()) {
                bail!(
                    "{ROOTS_ENV}={}: expected the primary and the backup root, found {} certificates",
                    Path::new(&path).display(),
                    ders.len()
                );
            }
            ders
        }
        None => {
            let mut out = Vec::new();
            for pem in EMBEDDED_ROOTS {
                out.extend(pem_certificates(pem.as_bytes())?);
            }
            out
        }
    };
    let mut it = ders.into_iter();
    Ok(it.next().map(|primary| Roots { primary, backup: it.next() }))
}

/// Every CERTIFICATE block of a PEM text, DER, in order.
pub fn pem_certificates(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>> {
    CertificateDer::pem_slice_iter(pem)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| anyhow!("bad PEM: {e:?}"))
}

/// `--shardx-proxy-tls-roots-pem=<base64 of the file>` for the engine (it reads no paths in its
/// sandbox); None without `SHARDX_PROXY_TLS_ROOTS`. An unreadable file is an error.
pub fn roots_pem_arg() -> Result<Option<String>> {
    let Some(path) = std::env::var_os(ROOTS_ENV) else { return Ok(None) };
    let data = std::fs::read(&path).with_context(|| format!("{ROOTS_ENV}={}", Path::new(&path).display()))?;
    Ok(Some(format!("--shardx-proxy-tls-roots-pem={}", base64(&data))))
}

/// Standard base64 with padding.
pub(crate) fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { ABC[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

/// proxy_tls_sticky.json in the default data folder.
pub fn default_sticky_path() -> PathBuf {
    crate::runtime::default_cache_dir().join(STICKY_FILE)
}

/// The remembered floor; a missing or broken file is the starting one.
pub fn read_sticky(path: &Path) -> Sticky {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Merges `sticky` into the file (only up) and returns what it now holds.
pub fn write_sticky(path: &Path, sticky: Sticky) -> Result<Sticky> {
    let merged = read_sticky(path).merged(sticky);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(&merged)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(merged)
}

/// N of "… G<N>", as `ps_proxy_tls::generation_of`.
pub fn generation_of(common_name: &str) -> Option<u32> {
    let tail = common_name.rsplit_once(" G")?.1;
    if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    tail.parse().ok()
}

/// (tag, value) of the DER element at the start of `der`, and what follows it.
fn tlv(der: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *der.first()?;
    let first = *der.get(1)?;
    let (len, head) = if first & 0x80 == 0 {
        (usize::from(first), 2)
    } else {
        let k = usize::from(first & 0x7f);
        if k == 0 || k > 4 {
            return None;
        }
        let len = der.get(2..2 + k)?.iter().fold(0usize, |n, b| (n << 8) | usize::from(*b));
        (len, 2 + k)
    };
    let value = der.get(head..head + len)?;
    Some((tag, value, &der[head + len..]))
}

/// The subject's commonName of a certificate.
pub fn subject_cn(der: &[u8]) -> Option<String> {
    let (_, cert, _) = tlv(der)?;
    let (_, mut tbs, _) = tlv(cert)?;
    let mut fields = Vec::new();
    while !tbs.is_empty() {
        let (tag, value, rest) = tlv(tbs)?;
        fields.push((tag, value));
        tbs = rest;
    }
    if fields.first()?.0 == 0xa0 {
        fields.remove(0); // [0] version
    }
    // serial, signature, issuer, validity, subject
    let mut name = fields.get(4)?.1;
    while !name.is_empty() {
        let (_, mut rdn, rest) = tlv(name)?;
        while !rdn.is_empty() {
            let (_, atv, next) = tlv(rdn)?;
            let (_, oid, value) = tlv(atv)?;
            if oid == [0x55, 0x04, 0x03] {
                let (_, s, _) = tlv(value)?;
                return Some(String::from_utf8_lossy(s).into_owned());
            }
            rdn = next;
        }
        name = rest;
    }
    None
}

/// Checks the proxy's chain (`chain[0]` the leaf, then the intermediates) for `server` at `now`:
/// first against the ShardX roots with the sticky rules of `ps_proxy_tls::client::verify`, which
/// updates `sticky`; a chain that does not lead to them at all, against `public`.
pub fn verify(
    roots: Option<&Roots>,
    public: &[TrustAnchor<'_>],
    chain: &[CertificateDer<'_>],
    server: &ServerName<'_>,
    now: UnixTime,
    sticky: &mut Sticky,
) -> Result<TlsTrust, VerifyError> {
    let chain_err = |e: webpki::Error| VerifyError::Chain(format!("{e:?}"));
    let (leaf, intermediates) = chain.split_first().ok_or_else(|| VerifyError::Chain("empty chain".into()))?;
    let ee = EndEntityCert::try_from(leaf).map_err(chain_err)?;
    // The anchor reached (subject, key) and the intermediate it signed (the last in the path).
    type Reached = ((Vec<u8>, Vec<u8>), Option<Vec<u8>>);
    let usage = |anchors: &[TrustAnchor<'_>]| -> Result<Reached, webpki::Error> {
        ee.verify_for_usage(ALL_VERIFICATION_ALGS, anchors, intermediates, now, KeyUsage::server_auth(), None, None)
            .map(|path| {
                let a = path.anchor();
                let top = path.intermediate_certificates().next_back().map(|c| c.der().as_ref().to_vec());
                ((a.subject.as_ref().to_vec(), a.subject_public_key_info.as_ref().to_vec()), top)
            })
    };
    if let Some(roots) = roots {
        let primary = anchor_from_trusted_cert(&roots.primary).map_err(chain_err)?;
        let backup = match &roots.backup {
            Some(b) => Some(anchor_from_trusted_cert(b).map_err(chain_err)?),
            None => None,
        };
        let all: Vec<TrustAnchor<'_>> = std::iter::once(primary.clone()).chain(backup.clone()).collect();
        let anchors: Vec<TrustAnchor<'_>> =
            if sticky.primary_distrusted { backup.clone().into_iter().collect() } else { all.clone() };
        match usage(&anchors) {
            Ok((anchor, top)) => {
                ee.verify_is_valid_for_subject_name(server).map_err(chain_err)?;
                let via_backup = backup.as_ref().is_some_and(|b| {
                    anchor.0 == b.subject.as_ref() && anchor.1 == b.subject_public_key_info.as_ref()
                });
                // The generation is the intermediate's that the root signed (the last in the path).
                let generation = top
                    .and_then(|der| subject_cn(&der))
                    .and_then(|cn| generation_of(&cn))
                    .ok_or(VerifyError::NoGeneration)?;
                if generation < sticky.min_generation {
                    return Err(VerifyError::OldGeneration { got: generation, min: sticky.min_generation });
                }
                sticky.min_generation = generation;
                if via_backup {
                    sticky.primary_distrusted = true;
                }
                return Ok(TlsTrust::ShardX);
            }
            Err(webpki::Error::UnknownIssuer) => {
                // Explicit, when the chain leads only to the distrusted primary.
                if sticky.primary_distrusted && usage(&all).is_ok() {
                    return Err(VerifyError::PrimaryDistrusted);
                }
                // Not ours: someone else's proxy, the public roots below.
            }
            Err(e) => return Err(chain_err(e)),
        }
    }
    usage(public).map_err(chain_err)?;
    ee.verify_is_valid_for_subject_name(server).map_err(chain_err)?;
    Ok(TlsTrust::Public)
}

/// The verifier rustls calls during the handshake: [`verify`], with the outcome kept for the caller.
#[derive(Debug)]
struct ProxyVerifier {
    roots: Option<Roots>,
    public: Vec<TrustAnchor<'static>>,
    provider: Arc<CryptoProvider>,
    /// The sticky floor before, then after a ShardX chain; the verdict.
    sticky: Mutex<Sticky>,
    outcome: Mutex<Option<Result<TlsTrust, String>>>,
}

impl ServerCertVerifier for ProxyVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let chain: Vec<CertificateDer<'_>> =
            std::iter::once(end_entity.clone()).chain(intermediates.iter().cloned()).collect();
        let mut sticky = *self.sticky.lock().unwrap();
        let verdict = verify(self.roots.as_ref(), &self.public, &chain, server_name, now, &mut sticky);
        *self.outcome.lock().unwrap() = Some(verdict.as_ref().map(|t| *t).map_err(|e| e.to_string()));
        match verdict {
            Ok(_) => {
                *self.sticky.lock().unwrap() = sticky;
                Ok(ServerCertVerified::assertion())
            }
            Err(e) => Err(rustls::Error::General(e.to_string())),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// The roots and stores a TLS check runs with; the defaults are [`load_roots`] and webpki-roots.
#[derive(Debug, Clone, Default)]
pub(crate) struct TlsSetup {
    /// None: [`load_roots`] (the variable or the embedded roots).
    pub roots: Option<Option<Roots>>,
    /// None: webpki-roots.
    pub public: Option<Vec<TrustAnchor<'static>>>,
}

/// TLS to the proxy with its certificate checked: the stream and whose root the chain reached.
/// The sticky floor in `sticky_path` is read and, after a ShardX chain and a finished handshake,
/// raised. Nothing is sent before the verdict.
pub(crate) async fn connect(
    host: &str,
    port: u16,
    timeout: Duration,
    sticky_path: &Path,
    setup: &TlsSetup,
) -> Result<(TlsStream<TcpStream>, TlsTrust)> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let roots = match &setup.roots {
        Some(r) => r.clone(),
        None => load_roots()?,
    };
    let verifier = Arc::new(ProxyVerifier {
        roots,
        public: setup.public.clone().unwrap_or_else(|| webpki_roots::TLS_SERVER_ROOTS.to_vec()),
        provider: provider.clone(),
        sticky: Mutex::new(read_sticky(sticky_path)),
        outcome: Mutex::new(None),
    });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| anyhow!("TLS: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone())
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    // An IP gets no SNI (rustls sends it for names only) and is matched against the leaf's IPs.
    let server = match host.parse::<IpAddr>() {
        Ok(ip) => ServerName::IpAddress(ip.into()),
        Err(_) => ServerName::try_from(host.to_string()).map_err(|e| anyhow!("bad proxy host {host}: {e}"))?,
    };
    let tcp = tokio::time::timeout(timeout, TcpStream::connect((host, port)))
        .await
        .map_err(|_| anyhow!("connect timeout"))?
        .with_context(|| "connect")?;
    let _ = tcp.set_nodelay(true);
    let handshake = TlsConnector::from(Arc::new(config)).connect(server, tcp);
    let stream = match tokio::time::timeout(timeout, handshake).await {
        Err(_) => bail!("TLS handshake timeout"),
        Ok(Ok(s)) => s,
        Ok(Err(e)) => match verifier.outcome.lock().unwrap().take() {
            Some(Err(why)) => bail!(why),
            _ => bail!("TLS: {e}"),
        },
    };
    let trust = match verifier.outcome.lock().unwrap().take() {
        Some(Ok(t)) => t,
        _ => bail!("TLS: the certificate was not checked"),
    };
    if trust == TlsTrust::ShardX {
        let sticky = *verifier.sticky.lock().unwrap();
        write_sticky(sticky_path, sticky).with_context(|| format!("write {}", sticky_path.display()))?;
    }
    Ok((stream, trust))
}

/// The verifier of an HTTP client through the proxy (reqwest takes one TLS config for both): the
/// connection to the proxy (`server` is its host) gets [`verify`] with the sticky floor; any other
/// name is a site behind the proxy and gets the ordinary check against the public roots. The
/// floor a ShardX chain raises is written once the proxy also proved its key (the handshake
/// signature), not on the certificate alone.
#[derive(Debug)]
struct RouteVerifier {
    proxy: ServerName<'static>,
    roots: Option<Roots>,
    public: Vec<TrustAnchor<'static>>,
    sticky_path: PathBuf,
    sites: Arc<rustls::client::WebPkiServerVerifier>,
    provider: Arc<CryptoProvider>,
    /// The proxy's leaf and the floor its chain set, until its signature is checked.
    pending: Mutex<Option<(Vec<u8>, Sticky)>>,
}

impl ServerCertVerifier for RouteVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if *server_name != self.proxy {
            return self.sites.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now);
        }
        let chain: Vec<CertificateDer<'_>> =
            std::iter::once(end_entity.clone()).chain(intermediates.iter().cloned()).collect();
        let mut sticky = read_sticky(&self.sticky_path);
        match verify(self.roots.as_ref(), &self.public, &chain, server_name, now, &mut sticky) {
            Ok(TlsTrust::ShardX) => {
                *self.pending.lock().unwrap() = Some((end_entity.as_ref().to_vec(), sticky));
                Ok(ServerCertVerified::assertion())
            }
            Ok(TlsTrust::Public) => Ok(ServerCertVerified::assertion()),
            Err(e) => Err(rustls::Error::General(e.to_string())),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let valid = verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)?;
        let mut pending = self.pending.lock().unwrap();
        if pending.as_ref().is_some_and(|(leaf, _)| leaf.as_slice() == cert.as_ref()) {
            if let Some((_, sticky)) = pending.take() {
                let _ = write_sticky(&self.sticky_path, sticky);
            }
        }
        Ok(valid)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// For reqwest through an https proxy at `proxy_host` (`use_preconfigured_tls`): its certificate
/// is checked as [`connect`] checks it, with the floor in `sticky_path`; the sites behind it are
/// checked against webpki-roots, as reqwest's own config does.
pub fn reqwest_tls(proxy_host: &str, sticky_path: &Path) -> Result<ClientConfig> {
    reqwest_tls_with(proxy_host, sticky_path, &TlsSetup::default())
}

pub(crate) fn reqwest_tls_with(proxy_host: &str, sticky_path: &Path, setup: &TlsSetup) -> Result<ClientConfig> {
    let host = proxy_host.trim_start_matches('[').trim_end_matches(']');
    let proxy = ServerName::try_from(host.to_string()).map_err(|e| anyhow!("bad proxy host {host}: {e}"))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let site_roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let sites = rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(site_roots), provider.clone())
        .build()
        .map_err(|e| anyhow!("TLS: {e}"))?;
    let roots = match &setup.roots {
        Some(r) => r.clone(),
        None => load_roots()?,
    };
    let verifier = Arc::new(RouteVerifier {
        proxy,
        roots,
        public: setup.public.clone().unwrap_or_else(|| webpki_roots::TLS_SERVER_ROOTS.to_vec()),
        sticky_path: sticky_path.to_path_buf(),
        sites,
        provider: provider.clone(),
        pending: Mutex::new(None),
    });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| anyhow!("TLS: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    // reqwest clears it for the proxy; the sites get HTTP/1.1, as without this config.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

#[cfg(test)]
pub(crate) mod tests {
    //! The test CA of testdata/proxy_tls (made by sdks/python/tests/fixtures/proxy_tls/gen.sh):
    //! roots A (primary) and B (backup), intermediates G1/G2/G3/G5, a stranger's root; leaves for
    //! 127.0.0.1 as `<name>.pem` = leaf, intermediate, key.
    use super::*;

    pub(crate) fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/proxy_tls").join(format!("{name}.pem")))
            .unwrap()
    }

    pub(crate) fn certs(name: &str) -> Vec<CertificateDer<'static>> {
        pem_certificates(&fixture(name)).unwrap()
    }

    pub(crate) fn roots() -> Roots {
        Roots { primary: certs("root_a").remove(0), backup: Some(certs("root_b").remove(0)) }
    }

    fn ip() -> ServerName<'static> {
        ServerName::IpAddress("127.0.0.1".parse::<IpAddr>().unwrap().into())
    }

    fn check(name: &str, sticky: &mut Sticky) -> Result<TlsTrust, VerifyError> {
        verify(Some(&roots()), &[], &certs(name)[..2], &ip(), UnixTime::now(), sticky)
    }

    #[test]
    fn sticky_switch_and_generations() {
        let mut sticky = Sticky::default();
        assert_eq!(check("a_g1", &mut sticky), Ok(TlsTrust::ShardX));
        assert_eq!(sticky, Sticky { primary_distrusted: false, min_generation: 1 });
        // Another address: no; the public roots are not asked instead.
        let other = ServerName::IpAddress("127.0.0.2".parse::<IpAddr>().unwrap().into());
        assert!(matches!(
            verify(Some(&roots()), &[], &certs("a_g1")[..2], &other, UnixTime::now(), &mut sticky),
            Err(VerifyError::Chain(_))
        ));
        assert!(matches!(check("a_g1_other_ip", &mut sticky), Err(VerifyError::Chain(_))));
        // A stranger's root, with no public roots to fall back on: no.
        assert!(matches!(check("s_g9", &mut sticky), Err(VerifyError::Chain(_))));
        assert!(matches!(check("a_g1_expired", &mut sticky), Err(VerifyError::Chain(e)) if e.contains("Expired")));
        assert!(matches!(check("a_g1_outside", &mut sticky), Err(VerifyError::Chain(_))));
        assert_eq!(check("a_nogen", &mut sticky), Err(VerifyError::NoGeneration));
        assert_eq!(
            verify(Some(&roots()), &[], &certs("a_direct")[..1], &ip(), UnixTime::now(), &mut sticky),
            Err(VerifyError::NoGeneration)
        );

        // Generation 2: generation 1 is not taken any more.
        assert_eq!(check("a_g2", &mut sticky), Ok(TlsTrust::ShardX));
        assert_eq!(check("a_g1", &mut sticky), Err(VerifyError::OldGeneration { got: 1, min: 2 }));

        // The servers moved to the backup root: the primary is not taken any more.
        assert_eq!(check("b_g3", &mut sticky), Ok(TlsTrust::ShardX));
        assert_eq!(sticky, Sticky { primary_distrusted: true, min_generation: 3 });
        assert_eq!(check("a_g5", &mut sticky), Err(VerifyError::PrimaryDistrusted));
        assert_eq!(check("b_g3", &mut sticky), Ok(TlsTrust::ShardX));
        assert_eq!(sticky, Sticky { primary_distrusted: true, min_generation: 3 });
    }

    #[test]
    fn a_chain_that_is_not_ours_goes_to_the_public_roots() {
        let stranger = certs("stranger_root").remove(0);
        let public = [anchor_from_trusted_cert(&stranger).unwrap()];
        let mut sticky = Sticky::default();
        let chain = certs("s_g9");
        assert_eq!(verify(Some(&roots()), &public, &chain[..2], &ip(), UnixTime::now(), &mut sticky), Ok(TlsTrust::Public));
        assert_eq!(verify(None, &public, &chain[..2], &ip(), UnixTime::now(), &mut sticky), Ok(TlsTrust::Public));
        assert_eq!(sticky, Sticky::default(), "a public chain leaves the floor");
        // Without ShardX roots our own chain is not ours, and the public roots refuse it.
        assert!(matches!(
            verify(None, &public, &certs("a_g1")[..2], &ip(), UnixTime::now(), &mut sticky),
            Err(VerifyError::Chain(_))
        ));
    }

    #[test]
    fn generation_and_common_name() {
        assert_eq!(generation_of("ShardX Proxy Intermediate G12"), Some(12));
        assert_eq!(generation_of("ShardX Proxy Intermediate"), None);
        assert_eq!(generation_of("Something else"), None);
        assert_eq!(generation_of("ShardX Proxy Intermediate G+1"), None);
        assert_eq!(generation_of("ShardX Proxy Intermediate G99999999999"), None);
        assert_eq!(subject_cn(&certs("a_g1")[1]).as_deref(), Some("ShardX Proxy Intermediate G1"));
        assert_eq!(subject_cn(&certs("a_g1")[0]).as_deref(), Some("proxy"));
        assert_eq!(subject_cn(&certs("root_b")[0]).as_deref(), Some("Test Proxy Root B"));
        assert_eq!(subject_cn(&[0x30, 0x03, 0x02, 0x01, 0x00]), None);
    }

    #[test]
    fn the_sticky_file_only_goes_up() {
        let dir = std::env::temp_dir().join(format!("shardx-sticky-{}", rand::random::<u64>()));
        let p = dir.join("sub").join(STICKY_FILE);
        assert_eq!(read_sticky(&p), Sticky::default());
        write_sticky(&p, Sticky { primary_distrusted: false, min_generation: 3 }).unwrap();
        assert_eq!(
            write_sticky(&p, Sticky { primary_distrusted: true, min_generation: 1 }).unwrap(),
            Sticky { primary_distrusted: true, min_generation: 3 }
        );
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(json, serde_json::json!({ "primary_distrusted": true, "min_generation": 3 }));
        std::fs::write(&p, "{broken").unwrap();
        assert_eq!(read_sticky(&p), Sticky::default());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Sticky { primary_distrusted: false, min_generation: 1 }.floor_arg(), "--shardx-proxy-tls-floor=0,1");
        assert_eq!(Sticky { primary_distrusted: true, min_generation: 7 }.floor_arg(), "--shardx-proxy-tls-floor=1,7");
    }

    /// Tests that read or set SHARDX_PROXY_TLS_ROOTS take turns: the variable is the process's.
    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// What a fake TLS proxy saw: request lines (with whether the login came), the site's fate.
    #[derive(Default, Debug)]
    struct RouteSeen {
        requests: Vec<(String, bool)>,
        tls: usize,
        site_hello: bool,
        site_secure: bool,
    }

    const GEO: &str = r#"{"status":"success","query":"203.0.113.77","country":"Netherlands","countryCode":"NL","regionName":"NH","city":"Amsterdam","isp":"Test","timezone":"Europe/Amsterdam","lat":52.4,"lon":4.9}"#;

    /// TLS on its port (`proxy_bundle`); a forward request or a CONNECT to port 80 gets the geo
    /// JSON; inside a CONNECT to port 443 it plays the site with `a_g1`, which the client must
    /// refuse: the site is checked with the public roots, not the ShardX ones.
    async fn fake_tls_proxy(proxy_bundle: &str) -> (u16, Arc<Mutex<RouteSeen>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let cfg = crate::connect_udp::tests::server_config(proxy_bundle, false);
        let site = crate::connect_udp::tests::server_config("a_g1", false);
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(RouteSeen::default()));
        let s = seen.clone();
        async fn head<S: tokio::io::AsyncRead + Unpin>(c: &mut S) -> String {
            let mut buf = Vec::new();
            let mut b = [0u8; 1];
            while !buf.ends_with(b"\r\n\r\n") {
                match c.read(&mut b).await {
                    Ok(1) => buf.push(b[0]),
                    _ => break,
                }
            }
            String::from_utf8_lossy(&buf).to_string()
        }
        tokio::spawn(async move {
            while let Ok((c, _)) = tcp.accept().await {
                let (seen, cfg, site) = (s.clone(), cfg.clone(), site.clone());
                tokio::spawn(async move {
                    let Ok(mut t) = tokio_rustls::TlsAcceptor::from(cfg).accept(c).await else { return };
                    seen.lock().unwrap().tls += 1;
                    let h = head(&mut t).await;
                    let first = h.lines().next().unwrap_or_default().to_string();
                    let auth = h.lines().any(|l| l.eq_ignore_ascii_case("proxy-authorization: Basic dTpw"));
                    seen.lock().unwrap().requests.push((first.clone(), auth));
                    let answer = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{GEO}",
                        GEO.len()
                    );
                    if first.starts_with("CONNECT ") {
                        let _ = t.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await;
                        if first.split(' ').nth(1).is_some_and(|a| a.ends_with(":443")) {
                            seen.lock().unwrap().site_hello = true;
                            if tokio_rustls::TlsAcceptor::from(site).accept(t).await.is_ok() {
                                seen.lock().unwrap().site_secure = true;
                            }
                            return;
                        }
                        let inner = head(&mut t).await;
                        seen.lock().unwrap().requests.push((inner.lines().next().unwrap_or_default().to_string(), false));
                    }
                    let _ = t.write_all(answer.as_bytes()).await;
                    let _ = t.shutdown().await;
                });
            }
        });
        (port, seen)
    }

    /// The fixture roots for the variable, a sticky file of the test's own, a proxy on `port`.
    fn route_setup(port: u16) -> (std::path::PathBuf, crate::proxy::ParsedProxy) {
        let sticky = std::env::temp_dir().join(format!("shardx-route-{}.json", rand::random::<u64>()));
        let p = crate::proxy::parse_proxy(&format!("http://u:p@127.0.0.1:{port}")).unwrap();
        (sticky.clone(), p.via_tls(&sticky))
    }

    struct Roots4Test(Option<std::ffi::OsString>);
    impl Roots4Test {
        fn set() -> Self {
            let saved = std::env::var_os(ROOTS_ENV);
            std::env::set_var(ROOTS_ENV, Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/proxy_tls/roots.pem"));
            Roots4Test(saved)
        }
    }
    impl Drop for Roots4Test {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => std::env::set_var(ROOTS_ENV, v),
                None => std::env::remove_var(ROOTS_ENV),
            }
        }
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the variable must hold still through the request
    async fn geo_goes_to_the_proxy_over_tls_with_the_login() {
        let _turn = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _roots = Roots4Test::set();
        let (port, seen) = fake_tls_proxy("a_g1").await;
        let (sticky, route) = route_setup(port);
        assert_eq!(crate::proxy::proxy_to_arg(&route), format!("https://u:p@127.0.0.1:{port}"));
        let g = crate::geo::geo_check_via(Some(&route), "ip-api.com").await.unwrap();
        assert_eq!((g.ip.as_str(), g.country_code.as_str(), g.timezone.as_str()), ("203.0.113.77", "NL", "Europe/Amsterdam"));
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.tls, 1);
            assert!(seen.requests[0].0.starts_with("GET http://ip-api.com/json/"), "{:?}", seen.requests);
            assert!(seen.requests[0].1, "the login went inside TLS");
        }
        assert_eq!(read_sticky(&sticky), Sticky { primary_distrusted: false, min_generation: 1 });
        let _ = std::fs::remove_file(&sticky);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_refused_proxy_certificate_sends_nothing_and_the_floor_holds() {
        let _turn = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _roots = Roots4Test::set();
        let (port, seen) = fake_tls_proxy("a_g1_other_ip").await;
        let (sticky, route) = route_setup(port);
        assert!(crate::geo::geo_check_via(Some(&route), "ip-api.com").await.is_err());
        assert!(seen.lock().unwrap().requests.is_empty());

        let (port, seen) = fake_tls_proxy("a_g1").await;
        let (sticky2, route) = route_setup(port);
        write_sticky(&sticky2, Sticky { primary_distrusted: false, min_generation: 2 }).unwrap();
        let err = format!("{:?}", crate::geo::geo_check_via(Some(&route), "ip-api.com").await.unwrap_err());
        assert!(err.contains("older than 2"), "{err}");
        assert!(seen.lock().unwrap().requests.is_empty());
        let _ = (std::fs::remove_file(&sticky), std::fs::remove_file(&sticky2));
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn widevine_goes_through_the_tls_proxy_and_google_keeps_the_public_roots() {
        let _turn = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _roots = Roots4Test::set();
        let (port, seen) = fake_tls_proxy("a_g1").await;
        let (sticky, route) = route_setup(port);
        let cache = std::env::temp_dir().join(format!("shardx-route-cdm-{}", rand::random::<u64>()));
        let err = crate::widevine::fetch_widevine(Some(&route), "158.0.8127.36", None, &cache, false).await.unwrap_err();
        let err = format!("{err:#}");
        // The ShardX chain is fine for the proxy and nothing for Google's name.
        assert!(err.contains("UnknownIssuer"), "{err}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let seen = seen.lock().unwrap();
        assert_eq!(seen.requests[0], ("CONNECT update.googleapis.com:443 HTTP/1.1".to_string(), true));
        assert!(seen.site_hello && !seen.site_secure, "{seen:?}");
        let _ = (std::fs::remove_file(&sticky), std::fs::remove_dir_all(&cache));
    }

    /// Live: `SHARDX_TEST_TLS_ROUTE_PROXY=host:port:user:pass cargo test tls_route_live -- --nocapture`.
    #[tokio::test]
    async fn tls_route_live_geo_and_widevine_over_tls() {
        let Ok(spec) = std::env::var("SHARDX_TEST_TLS_ROUTE_PROXY") else {
            eprintln!("skipped: needs SHARDX_TEST_TLS_ROUTE_PROXY=host:port:user:pass");
            return;
        };
        let p: Vec<&str> = spec.trim().splitn(4, ':').collect();
        let base = crate::proxy::ParsedProxy {
            scheme: crate::proxy::ProxyScheme::Http,
            host: p[0].into(),
            port: p[1].parse().unwrap(),
            username: p[2].into(),
            password: p[3].into(),
            tls_sticky_path: None,
        };
        let sticky = std::env::temp_dir().join(format!("shardx-route-live-{}.json", rand::random::<u64>()));
        let route = base.via_tls(&sticky);
        let g = crate::geo::geo_check_via(Some(&route), "ip-api.com").await.unwrap();
        eprintln!("live geo over TLS: {} {} via {}", g.country_code, g.timezone, g.provider);
        assert!(!g.ip.is_empty());
        assert!(read_sticky(&sticky).min_generation >= 1);
        let cache = std::env::temp_dir().join(format!("shardx-route-live-cdm-{}", rand::random::<u64>()));
        let v = crate::widevine::fetch_widevine(Some(&route), "158.0.8127.36", None, &cache, false).await.unwrap();
        eprintln!("live Widevine over TLS: {v:?}");
        assert!(v.is_some() && crate::widevine::cdm_version_of(&cache).is_some());
        let _ = (std::fs::remove_file(&sticky), std::fs::remove_dir_all(&cache));
    }

    #[test]
    fn the_embedded_roots_are_the_production_ones_and_the_variable_replaces_them() {
        assert_eq!([base64(b"a"), base64(b"ab"), base64(b"abc")], ["YQ==", "YWI=", "YWJj"]);
        let _turn = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let hex = |d: &[u8]| ring::digest::digest(&ring::digest::SHA256, d).as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let embedded: Vec<_> = EMBEDDED_ROOTS.iter().map(|p| pem_certificates(p.as_bytes()).unwrap().remove(0)).collect();
        assert_eq!(hex(&embedded[0]), "a206b85828e2e9c0a90656c2c079c1ec74128667a91d036f6ce04b59fac629b7");
        assert_eq!(hex(&embedded[1]), "a1aaecb15030ab1a68bf6306f5eab174b1b3aa70ea150885db7c2d5ddcd5e8e2");
        assert_eq!(subject_cn(&embedded[0]).as_deref(), Some("ShardX Proxy Root A"));
        assert_eq!(subject_cn(&embedded[1]).as_deref(), Some("ShardX Proxy Root B"));
        let saved = std::env::var_os(ROOTS_ENV);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/proxy_tls");
        let sticky = std::env::temp_dir().join(format!("shardx-sticky-{}.json", rand::random::<u64>()));
        write_sticky(&sticky, Sticky { primary_distrusted: false, min_generation: 2 }).unwrap();

        std::env::set_var(ROOTS_ENV, dir.join("roots.pem"));
        let r = load_roots().unwrap().unwrap();
        assert_eq!((r.primary.as_ref(), r.backup.as_ref().map(|b| b.as_ref())), (certs("root_a")[0].as_ref(), Some(certs("root_b")[0].as_ref())));
        let want = format!("--shardx-proxy-tls-roots-pem={}", base64(&fixture("roots")));
        assert_eq!(roots_pem_arg().unwrap().as_deref(), Some(want.as_str()));
        assert_eq!(crate::proxy::proxy_tls_args(&sticky).unwrap(), ["--shardx-proxy-tls-floor=0,2".to_string(), want]);

        std::env::set_var(ROOTS_ENV, dir.join("root_a.pem"));
        assert!(load_roots().unwrap().unwrap().backup.is_none());

        std::env::set_var(ROOTS_ENV, dir.join("missing.pem"));
        assert!(load_roots().is_err());
        assert!(roots_pem_arg().is_err());
        assert!(crate::proxy::proxy_tls_args(&sticky).is_err());

        std::env::remove_var(ROOTS_ENV);
        let r = load_roots().unwrap().unwrap();
        assert_eq!((r.primary.as_ref(), r.backup.as_ref().map(|b| b.as_ref())), (embedded[0].as_ref(), Some(embedded[1].as_ref())));
        assert_eq!(roots_pem_arg().unwrap(), None, "the engine has them too: nothing to hand over");
        assert_eq!(crate::proxy::proxy_tls_args(&sticky).unwrap(), ["--shardx-proxy-tls-floor=0,2"]);

        if let Some(v) = saved {
            std::env::set_var(ROOTS_ENV, v);
        }
        let _ = std::fs::remove_file(&sticky);
    }
}
