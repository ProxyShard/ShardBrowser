"""TLS to an HTTP proxy on its own port, and the check of its certificate (CONTRACT §2).

The proxy (TunnelMate) answers TLS on the same port as plain HTTP: it tells them apart by the
first byte. TLS 1.3 only, no SNI for an IP, ALPN http/1.1 (the probe speaks nothing else).

The certificate passes when its chain leads to one of the two ShardX roots (primary, backup),
the leaf names the IP or host we connected to, it is in date and for serverAuth; on top, the
irreversible switch of client.rs (proxyshard-platform, ps-proxy-tls):

  • a chain from the backup root → the primary is distrusted from then on;
  • the intermediate under the root is "ShardX Proxy Intermediate G<N>" → no generation below
    the highest N seen is accepted.

Both are kept in `proxy_tls_sticky.json` in the SDK's data folder and only ever go up. A chain
that does not lead to a ShardX root at all (someone else's proxy with a public certificate) is
checked against the public roots for the same IP or name; a chain that leads to a ShardX root
but fails (expired, another IP, an old generation, the primary after the switch) is refused,
with no second try.

Stdlib only. The chain the verification built is read with `get_verified_chain()` (3.13+) or
the same internal call of 3.10–3.12; Python 3.9 cannot see it, so it refuses rather than
guess.
An SSL library without TLS 1.3 (LibreSSL 2.8 of Apple's /usr/bin/python3) has no TLS check.
"""
from __future__ import annotations

import base64
import ipaddress
import json
import os
import socket
import ssl
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

# The two public ShardX roots, PEM: primary ("ShardX Proxy Root A", SHA-256 A2:06:B8:58…29:B7),
# then backup ("ShardX Proxy Root B", A1:AA:EC:B1…E8:E2). Public, not secret; used only for the
# connection to the proxy, never put in a system store. SHARDX_PROXY_TLS_ROOTS replaces them.
EMBEDDED_ROOTS: tuple[str, str] = (
    # primary
    "-----BEGIN CERTIFICATE-----\n"
    "MIICEDCCAbagAwIBAgIUC6bhP/I+q8ovU8OazyMkPkF630swCgYIKoZIzj0EAwIw\n"
    "HjEcMBoGA1UEAwwTU2hhcmRYIFByb3h5IFJvb3QgQTAeFw0yNjEyMDQwODMzNTBa\n"
    "Fw00NjExMzAwODMzNTBaMB4xHDAaBgNVBAMME1NoYXJkWCBQcm94eSBSb290IEEw\n"
    "WTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARkdo3toaW8axN3yvjnFzN+ARd6kMAl\n"
    "rA4HVGcOqZthSgbtnBV+NymbHY2Hd4nO8PEcF7RtL33edfYnnGwSEUKNo4HRMIHO\n"
    "MA4GA1UdDwEB/wQEAwIBBjCBiwYDVR0eAQH/BIGAMH6gfDAKhwgAAAAAAAAAADAi\n"
    "hyAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAADASghByZWxheS5zaGFy\n"
    "ZHguY29tMA+CDWRjLnNoYXJkeC5jb20wEIIOaXNwLnNoYXJkeC5jb20wE4IRbW9i\n"
    "aWxlLnNoYXJkeC5jb20wHQYDVR0OBBYEFHZor5XdFDO4bz+Cpgg4vIKjZ2UqMA8G\n"
    "A1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIgQj+HXOfttd1lHhIokAk5\n"
    "1MqKw/sKh9Q3vkl//JV0GIICIQDfuKYQ5HL/UwVQocLlAjkRFxmj8sU9/5+5oqD4\n"
    "zpUBBQ==\n"
    "-----END CERTIFICATE-----\n",
    # backup
    "-----BEGIN CERTIFICATE-----\n"
    "MIICEDCCAbagAwIBAgIUTX8CZTtdPzOQ60Zl0y1ZJa73ckEwCgYIKoZIzj0EAwIw\n"
    "HjEcMBoGA1UEAwwTU2hhcmRYIFByb3h5IFJvb3QgQjAeFw0yNjEyMDQwODMzNTBa\n"
    "Fw00NjExMzAwODMzNTBaMB4xHDAaBgNVBAMME1NoYXJkWCBQcm94eSBSb290IEIw\n"
    "WTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAARlDYGwgA1ZNz32GiMJDmXK/WeWk947\n"
    "AzSzTSls3X/v0a8d8myKUVZCDqkAECzGsCT7cXTQYVlcE+BEeGgNkFfko4HRMIHO\n"
    "MA4GA1UdDwEB/wQEAwIBBjCBiwYDVR0eAQH/BIGAMH6gfDAKhwgAAAAAAAAAADAi\n"
    "hyAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAADASghByZWxheS5zaGFy\n"
    "ZHguY29tMA+CDWRjLnNoYXJkeC5jb20wEIIOaXNwLnNoYXJkeC5jb20wE4IRbW9i\n"
    "aWxlLnNoYXJkeC5jb20wHQYDVR0OBBYEFNRd7sQQfDTkHEydcJfJ7JKxKTtGMA8G\n"
    "A1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIhANAza4oAWPPnyTybwyKk\n"
    "LmNn1E06ecbQvoCKG2pta56WAiBFN31NinEtW11XGyz8xl52SDA+oQ56CtTvHvtk\n"
    "eNtZRg==\n"
    "-----END CERTIFICATE-----\n",
)
# Path to a PEM file (primary, then backup) that replaces the embedded roots; the stand's test CA.
ROOTS_ENV = "SHARDX_PROXY_TLS_ROOTS"
STICKY_FILE = "proxy_tls_sticky.json"
GENERATION_PREFIX = "ShardX Proxy Intermediate G"

_CN_OID = b"\x55\x04\x03"
# OpenSSL verify codes of a chain that does not reach any trusted root.
_NOT_BUILT = {2, 18, 19, 20, 21}


class ProxyTlsError(Exception):
    """The TLS connection to the proxy or its certificate failed; nothing was sent through it."""


@dataclass(frozen=True)
class Roots:
    """The ShardX roots, DER: primary, then backup (None with a one-root file, as on a stand)."""
    primary: bytes
    backup: Optional[bytes] = None

    def all(self) -> list[bytes]:
        return [self.primary] + ([self.backup] if self.backup else [])


@dataclass(frozen=True)
class Sticky:
    """What the client remembers between connections (client.rs `Sticky`)."""
    primary_distrusted: bool = False
    min_generation: int = 0

    def merged(self, other: "Sticky") -> "Sticky":
        """Only up: once distrusted, always; the highest generation seen."""
        return Sticky(self.primary_distrusted or other.primary_distrusted,
                      max(self.min_generation, other.min_generation))

    def floor_arg(self) -> str:
        """`--shardx-proxy-tls-floor=<0|1>,<N>` for the engine."""
        return f"--shardx-proxy-tls-floor={int(self.primary_distrusted)},{self.min_generation}"


def default_data_dir() -> Path:
    """The SDK's data folder, as `runtime.RUNTIME_DIR`."""
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "shardx-sdk"
    if sys.platform == "win32":
        return Path(os.environ.get("LOCALAPPDATA", Path.home())) / "shardx-sdk"
    return Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache")) / "shardx-sdk"


def default_sticky_path() -> Path:
    return default_data_dir() / STICKY_FILE


def read_sticky(path: Optional[Path] = None) -> Sticky:
    """The remembered floor; a missing or broken file is the starting one."""
    try:
        d = json.loads(Path(path or default_sticky_path()).read_text(encoding="utf-8"))
        gen = d.get("min_generation", 0)
        return Sticky(bool(d.get("primary_distrusted", False)),
                      gen if isinstance(gen, int) and 0 <= gen < 1 << 32 else 0)
    except (OSError, ValueError, AttributeError):
        return Sticky()


def write_sticky(path: Optional[Path], sticky: Sticky) -> Sticky:
    """Merges `sticky` into the file (only up) and returns what it now holds."""
    path = Path(path or default_sticky_path())
    merged = read_sticky(path).merged(sticky)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    tmp.write_text(json.dumps({"primary_distrusted": merged.primary_distrusted,
                               "min_generation": merged.min_generation}), encoding="utf-8")
    os.replace(tmp, path)
    return merged


def pem_certificates(text: str) -> list[bytes]:
    """The DER of every CERTIFICATE block, in order."""
    out, inside, lines = [], False, []
    for line in text.splitlines():
        line = line.strip()
        if line == "-----BEGIN CERTIFICATE-----":
            inside, lines = True, []
        elif line == "-----END CERTIFICATE-----" and inside:
            out.append(base64.b64decode("".join(lines)))
            inside = False
        elif inside:
            lines.append(line)
    return out


def roots_file() -> Optional[str]:
    """SHARDX_PROXY_TLS_ROOTS, when set."""
    return os.environ.get(ROOTS_ENV) or None


def roots_pem_arg() -> Optional[str]:
    """`--shardx-proxy-tls-roots-pem=<base64 of the file>` for the engine (it reads no paths in
    its sandbox); None without SHARDX_PROXY_TLS_ROOTS. An unreadable file raises."""
    path = roots_file()
    if not path:
        return None
    try:
        data = Path(path).read_bytes()
    except OSError as e:
        raise ProxyTlsError(f"{ROOTS_ENV}={path}: {e}") from None
    return "--shardx-proxy-tls-roots-pem=" + base64.b64encode(data).decode()


def load_roots() -> Optional[Roots]:
    """The ShardX roots: SHARDX_PROXY_TLS_ROOTS when set, else the embedded ones; None when empty."""
    path = roots_file()
    if path:
        try:
            ders = pem_certificates(Path(path).read_text(encoding="utf-8"))
        except (OSError, ValueError) as e:
            raise ProxyTlsError(f"{ROOTS_ENV}={path}: {e}") from None
        if not 1 <= len(ders) <= 2:
            raise ProxyTlsError(f"{ROOTS_ENV}={path}: expected the primary and the backup root, found {len(ders)} certificates")
    else:
        ders = [d for pem in EMBEDDED_ROOTS for d in pem_certificates(pem)]
    if not ders:
        return None
    return Roots(ders[0], ders[1] if len(ders) > 1 else None)


def generation_of(common_name: str) -> Optional[int]:
    """N of "… G<N>", as `ps_proxy_tls::generation_of`."""
    head, sep, tail = common_name.rpartition(" G")
    if not sep or not tail.isascii() or not tail.isdigit():
        return None
    n = int(tail)
    return n if n < 1 << 32 else None


def _tlv(der: bytes, at: int) -> tuple[int, int, int]:
    """(tag, start, end) of the DER element at `at`."""
    tag, n = der[at], der[at + 1]
    at += 2
    if n & 0x80:
        k = n & 0x7F
        n = int.from_bytes(der[at:at + k], "big")
        at += k
    if at + n > len(der):
        raise ValueError("truncated DER")
    return tag, at, at + n


def subject_cn(der: bytes) -> Optional[str]:
    """The subject's commonName of a certificate, or None."""
    try:
        _, s, _ = _tlv(der, 0)          # Certificate
        _, s, e = _tlv(der, s)          # TBSCertificate
        fields = []
        while s < e:
            f = _tlv(der, s)
            fields.append(f)
            s = f[2]
        if fields and fields[0][0] == 0xA0:  # [0] version
            fields = fields[1:]
        _, at, end = fields[4]              # serial, signature, issuer, validity, subject
        while at < end:
            _, rs, re_ = _tlv(der, at)      # RelativeDistinguishedName (SET)
            a = rs
            while a < re_:
                _, vs, ve = _tlv(der, a)    # AttributeTypeAndValue
                _, os_, oe = _tlv(der, vs)
                if der[os_:oe] == _CN_OID:
                    _, xs, xe = _tlv(der, oe)
                    return der[xs:xe].decode("utf-8", "replace")
                a = ve
            at = re_
    except (IndexError, ValueError):
        return None
    return None


def judge_shardx_chain(chain: list[bytes], roots: Roots, sticky: Sticky) -> Sticky:
    """The sticky rules over a chain already verified up to a ShardX root (leaf first, root
    last): the new floor to remember, or ProxyTlsError."""
    via_backup = roots.backup is not None and chain[-1] == roots.backup
    if sticky.primary_distrusted and not via_backup:
        raise ProxyTlsError("chain of the primary root after the switch to the backup root")
    # The generation is the intermediate's that the root signed.
    gen = generation_of(subject_cn(chain[-2]) or "") if len(chain) >= 3 else None
    if gen is None:
        raise ProxyTlsError("intermediate without a generation")
    if gen < sticky.min_generation:
        raise ProxyTlsError(f"intermediate generation {gen} is older than {sticky.min_generation}")
    return Sticky(sticky.primary_distrusted or via_backup, gen)


def _verified_chain(s: ssl.SSLSocket) -> Optional[list[bytes]]:
    """The chain OpenSSL verified, leaf first, root last; None before Python 3.10."""
    if hasattr(s, "get_verified_chain"):
        return list(s.get_verified_chain())
    inner = getattr(getattr(s, "_sslobj", None), "get_verified_chain", None)
    if inner is None:
        return None
    import _ssl
    return [c.public_bytes(_ssl.ENCODING_DER) for c in (inner() or [])]


def _is_ip(host: str) -> bool:
    try:
        ipaddress.ip_address(host)
        return True
    except ValueError:
        return False


def _context(cadata: list[bytes], public: bool, cls: type = ssl.SSLContext) -> ssl.SSLContext:
    ctx = cls(ssl.PROTOCOL_TLS_CLIENT)              # hostname/IP check, CERT_REQUIRED
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    ctx.set_alpn_protocols(["http/1.1"])
    if public:
        ctx.load_default_certs()
        if not ctx.cert_store_stats().get("x509_ca"):
            # A Python without the system store (python.org on macOS): certifi comes with httpx.
            try:
                import certifi
                ctx.load_verify_locations(cafile=certifi.where())
            except (ImportError, OSError):
                pass
    for der in cadata:
        ctx.load_verify_locations(cadata=der)
    return ctx


def _handshake(ctx: ssl.SSLContext, host: str, port: int, timeout: float) -> ssl.SSLSocket:
    try:
        raw = socket.create_connection((host, port), timeout=timeout)
    except socket.timeout:
        raise ProxyTlsError("connect timeout") from None
    except OSError as e:
        raise ProxyTlsError(f"connect: {e}") from None
    try:
        raw.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        # An IP gets no SNI and is matched against the IP addresses of the leaf.
        return ctx.wrap_socket(raw, server_hostname=host)
    except BaseException:
        raw.close()
        raise


def _anchors(roots: Optional[Roots], sticky: Sticky) -> list[bytes]:
    """The ShardX roots to trust: both, or the backup alone after the switch."""
    if roots is None:
        return []
    if sticky.primary_distrusted:
        return [roots.backup] if roots.backup else []
    return roots.all()


def _judge(s, roots: Optional[Roots], sticky_path: Optional[Path]) -> str:
    """After a handshake that OpenSSL verified against the ShardX + public store: whose root
    the chain reached, with the sticky rules for a ShardX one (the floor raised in the file).
    Raises ProxyTlsError."""
    if roots is None:
        return "public"
    chain = _verified_chain(s)
    if chain is None:
        raise ProxyTlsError("the TLS check of a ShardX proxy needs Python 3.10 or newer")
    if not chain or chain[-1] not in roots.all():
        return "public"
    write_sticky(sticky_path, judge_shardx_chain(chain, roots, read_sticky(sticky_path)))
    return "shardx"


def connect(host: str, port: int, timeout: float = 6.0, *,
            sticky_path: Optional[Path] = None) -> tuple[ssl.SSLSocket, str]:
    """TLS to the proxy with its certificate checked: (socket, "shardx" | "public"). The sticky
    floor in `sticky_path` (default: the SDK's data folder) is read and, after a ShardX chain,
    raised. Raises ProxyTlsError; nothing has been sent through the socket."""
    host = host.strip("[]")
    if not ssl.HAS_TLSv1_3:
        raise ProxyTlsError(f"TLS to the proxy is 1.3 only, and this Python's {ssl.OPENSSL_VERSION} has no TLS 1.3")
    roots = load_roots()
    sticky = read_sticky(sticky_path)
    # One store: the ShardX roots and the public ones. A chain to a ShardX root is judged by the
    # rules below; one to a public root is someone else's proxy with a public certificate.
    ctx = _context(_anchors(roots, sticky), public=True)
    try:
        s = _handshake(ctx, host, port, timeout)
    except ssl.SSLCertVerificationError as e:
        if (roots is not None and sticky.primary_distrusted and e.verify_code in _NOT_BUILT
                and _verifies(roots.primary, host, port, timeout)):
            raise ProxyTlsError("certificate of the proxy: chain of the primary root after the switch to the backup root") from None
        raise ProxyTlsError(f"certificate of the proxy: {e.verify_message or e}") from None
    except ssl.SSLError as e:
        raise ProxyTlsError(f"TLS: {e.reason or e}") from None
    except socket.timeout:
        raise ProxyTlsError("TLS handshake timeout") from None
    except OSError as e:
        raise ProxyTlsError(f"TLS: {e}") from None
    try:
        return s, _judge(s, roots, sticky_path)
    except BaseException:
        s.close()
        raise


# ---- the same check for an HTTP client's connection to the proxy (httpx) ----
#
# httpx keeps two TLS settings: `httpx.Proxy(url, ssl_context=...)` for the connection to the
# proxy, and the client's own for the sites behind it (httpcore wraps those inside the tunnel
# with that context). The proxy's context below runs the judgement above right after its
# handshake; the sites keep the ordinary public roots.

def _after_handshake(s) -> None:
    ctx = s.context
    try:
        _judge(s, ctx.shardx_roots, ctx.shardx_sticky_path)
    except ProxyTlsError as e:
        raise ssl.SSLCertVerificationError(str(e)) from None


class _ProxySSLSocket(ssl.SSLSocket):
    def do_handshake(self, block=False):
        super().do_handshake(block)
        _after_handshake(self)


class _ProxySSLObject(ssl.SSLObject):
    def do_handshake(self):
        super().do_handshake()
        _after_handshake(self)


class _ProxyContext(ssl.SSLContext):
    shardx_roots: Optional[Roots] = None
    shardx_sticky_path: Optional[Path] = None


def proxy_ssl_context(sticky_path: Optional[Path] = None) -> ssl.SSLContext:
    """The context for an HTTP client's TLS to the proxy (`httpx.Proxy(..., ssl_context=)`):
    the same check as `connect` — ShardX roots with the sticky floor in `sticky_path`, else the
    public roots — run on every handshake with the proxy. Not for the sites behind it."""
    if not ssl.HAS_TLSv1_3:
        raise ProxyTlsError(f"TLS to the proxy is 1.3 only, and this Python's {ssl.OPENSSL_VERSION} has no TLS 1.3")
    roots = load_roots()
    ctx = _context(_anchors(roots, read_sticky(sticky_path)), public=True, cls=_ProxyContext)
    ctx.shardx_roots = roots
    ctx.shardx_sticky_path = sticky_path
    ctx.sslsocket_class = _ProxySSLSocket
    ctx.sslobject_class = _ProxySSLObject
    return ctx


def _verifies(root: bytes, host: str, port: int, timeout: float) -> bool:
    """Whether the proxy's chain verifies against `root` alone (for the error's wording)."""
    try:
        _handshake(_context([root], public=False), host, port, timeout).close()
        return True
    except (ssl.SSLError, OSError, ProxyTlsError):
        return False
