"""Proxy URL parsing + UDP probe: SOCKS5 UDP_ASSOCIATE, HTTP bound UDP; TLS to an HTTP proxy.

The probe mirrors what the launcher does before deciding whether to
enable QUIC and which WebRTC policy to apply. SOCKS5:

  • TCP control: greet (no-auth + user/pass), sub-negotiate auth,
    send CMD=0x03 (UDP_ASSOCIATE) with BND.ADDR=0.0.0.0:0.
  • If the server replies REP=0x00 (success), parse the relay
    endpoint and send a wrapped STUN Binding Request (RFC 5389)
    to a public STUN server through the relay — this is the same
    UDP path WebRTC actually uses.
  • If a STUN Binding Success Response with our txn-id comes back,
    return RTT in ms.
  • The same is asked of an IPv6 STUN server (ATYP=0x04): a relay may
    carry UDP to one family only (#179). Either family is UDP for QUIC;
    WebRTC through the relay needs IPv4.

An HTTP proxy relays UDP by bound UDP (draft-ietf-masque-connect-udp-listen-16),
as the engine does: one tunnel, a context per STUN server, the request in a
DATAGRAM capsule. The proxy no longer serves plain CONNECT-UDP (one target per
request): it answers 400.

TLS to an HTTP proxy goes to the same port (the proxy tells by the first byte):
`probe_tls` shakes hands, checks the certificate (proxy_tls.py) and asks for UDP
inside TLS. An `https://` proxy is TLS only; its UDP is asked inside TLS too.

Anything short of a full round-trip → no family in the result, with
`error` saying why → the caller disables QUIC and forces tcp_only WebRTC.
"""
from __future__ import annotations

import base64
import ipaddress
import secrets
import socket
import struct
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Optional
from urllib.parse import quote, unquote, urlparse

try:
    from . import proxy_tls as _tls
except ImportError:  # loaded alone by its path, as the tests do: the sibling file the same way
    import importlib.util as _ilu
    import sys as _sys
    _spec = _ilu.spec_from_file_location("shardx_proxy_tls", Path(__file__).with_name("proxy_tls.py"))
    _tls = _ilu.module_from_spec(_spec)
    _sys.modules[_spec.name] = _tls
    _spec.loader.exec_module(_tls)


# IP literals so the relay doesn't need DNS; Google first, as in the launcher.
# 162.159.207.55 and Nextcloud's 18.197.99.114 went silent by 12.2026.
_STUN_TARGETS: tuple[tuple[str, int], ...] = (
    ("74.125.250.129", 19302),    # stun.l.google.com
    ("162.159.207.0", 3478),      # stun.cloudflare.com
)
# The same over IPv6 (#179): Google's, then Cloudflare's.
_STUN_TARGETS_V6: tuple[tuple[str, int], ...] = (
    ("2001:4860:4864:5:8000::1", 19302),  # stun.l.google.com
    ("2606:4700:49::", 3478),             # stun.cloudflare.com
)
_STUN_MAGIC = b"\x21\x12\xa4\x42"


@dataclass(frozen=True)
class UdpReach:
    """What the relay carried, by destination family (#179): RTT in ms."""
    v4_ms: Optional[float] = None
    v6_ms: Optional[float] = None
    # Why no family came back, in the launcher's words; None when one did.
    error: Optional[str] = None
    # HTTP bind: the tunnel's outside address ("ip:port"), as the proxy put it in Proxy-Public-Address.
    public_address: Optional[str] = None

    @property
    def ms(self) -> Optional[float]:
        """The faster family's RTT; None when neither came back."""
        both = [m for m in (self.v4_ms, self.v6_ms) if m is not None]
        return min(both) if both else None

    @property
    def quic(self) -> bool:
        """QUIC sends names, so either family carries it; where it fails, Chrome uses TCP."""
        return self.ms is not None

    @property
    def webrtc(self) -> bool:
        """WebRTC through the relay needs IPv4: its peers and most STUN/TURN servers are IPv4."""
        return self.v4_ms is not None

    @property
    def families(self) -> list[str]:
        return [f for f, m in (("ipv4", self.v4_ms), ("ipv6", self.v6_ms)) if m is not None]


@dataclass(frozen=True)
class ParsedProxy:
    scheme: str          # "socks5" | "http" | "https"
    host: str
    port: int
    username: Optional[str]
    password: Optional[str]
    # https: proxy_tls_sticky.json for the check of the proxy's certificate (None: the SDK's
    # data folder). The SDK's own requests through an https proxy (geo, Widevine) use it.
    tls_sticky_path: Optional[Path] = None

    @property
    def is_socks5(self) -> bool:
        return self.scheme == "socks5"

    def via_tls(self, sticky_path: Optional[Path] = None) -> "ParsedProxy":
        """The same HTTP proxy with TLS on its port (`https://`), as a launch with TLS uses it."""
        scheme = "https" if self.scheme == "http" else self.scheme
        return replace(self, scheme=scheme, tls_sticky_path=sticky_path)

    def to_arg(self, tls: bool = False) -> str:
        """Format as ShardX engine's `--proxy-server` argument.  Includes
        URL-encoded `user:pass@` when present — the ShardX fork honours
        inline credentials in `--proxy-server` (stock Chromium does not)
        so this is the only mechanism the SDK needs to authenticate
        SOCKS5 / HTTP-proxy traffic.  Mirrors the launcher's Rust
        `ProxyEntry::to_proxy_server_arg` exactly.

        `tls`: an HTTP proxy goes as `https://` — TLS to the proxy on the
        same port, TCP and UDP alike. `https://` is TLS whatever it says.
        """
        scheme = "https" if tls and self.scheme == "http" else self.scheme
        host_port = f"{self.host}:{self.port}"
        if self.username or self.password:
            u = quote((self.username or ""), safe="")
            p = quote((self.password or ""), safe="")
            return f"{scheme}://{u}:{p}@{host_port}"
        return f"{scheme}://{host_port}"


def parse_proxy(url: str) -> ParsedProxy:
    """Accept `socks5://user:pass@host:port`, `http://host:port`, etc."""
    u = urlparse(url)
    scheme = (u.scheme or "socks5").lower()
    if scheme not in ("socks5", "http", "https"):
        raise ValueError(f"Unsupported proxy scheme: {scheme}")
    if not u.hostname or not u.port:
        raise ValueError(f"Proxy URL must include host and port: {url}")
    return ParsedProxy(
        scheme=scheme,
        host=u.hostname,
        port=u.port,
        username=unquote(u.username) if u.username else None,
        password=unquote(u.password) if u.password else None,
    )


def probe_udp(proxy: ParsedProxy, timeout: float = 6.0) -> Optional[float]:
    """Return UDP RTT (ms) through the proxy's relay, or None if unavailable."""
    return probe_udp_reach(proxy, timeout=timeout, both=False).ms


def _stun_wrap(ip: str, port: int, txn: bytes) -> bytes:
    """A STUN Binding Request in a SOCKS5 UDP header of its family (ATYP 1 or 4)."""
    if ":" in ip:
        head = b"\x00\x00\x00\x04" + socket.inet_pton(socket.AF_INET6, ip)
    else:
        head = b"\x00\x00\x00\x01" + socket.inet_aton(ip)
    return head + struct.pack("!H", port) + b"\x00\x01\x00\x00" + _STUN_MAGIC + txn


def _stun_success_txns(reply: bytes) -> list[bytes]:
    """The txn-ids of every STUN Binding Success anywhere in a relayed datagram: the cookie and our
    random txn-id decide, not the wrapper, which some relays fill in their own way (RSV, FRAG, ATYP
    or none; #226)."""
    out = []
    i = reply.find(_STUN_MAGIC, 4)
    while i != -1:
        at = i - 4
        if reply[at:at + 2] == b"\x01\x01" and len(reply) >= at + 20:
            out.append(bytes(reply[at + 8:at + 20]))
        i = reply.find(_STUN_MAGIC, i + 1)
    return out


def _stun_through_relay(udp: socket.socket, relay: tuple[str, int], timeout: float, both: bool,
                        setup: float, targets: Optional[dict[bool, tuple]] = None) -> dict[bool, float]:
    """STUN through the relay one family at a time, IPv4 first: a relay that drops the whole
    association over an IPv6 datagram lost the IPv4 answer too when both went out together (#226).
    Each family asks its first server, its next one halfway through its window; an answer counts
    whenever it comes. IPv6 is asked with `both`, or when IPv4 stayed silent (#179).
    Round trips in ms, `setup` (seconds before the first request) included."""
    targets = targets or {False: _STUN_TARGETS, True: _STUN_TARGETS_V6}
    deadline = time.monotonic() + timeout
    got: dict[bool, float] = {}
    asked: dict[bytes, tuple[bool, float]] = {}

    def ask(v6: bool, ip: str, port: int) -> None:
        txn = secrets.token_bytes(12)
        asked[txn] = (v6, time.monotonic())
        try:
            udp.sendto(_stun_wrap(ip, port, txn), relay)
        except OSError:
            pass  # a lost send is a silent family

    def phase(v6: bool, window: float) -> None:
        servers = list(targets[v6])
        if not servers or window <= 0:
            return
        now = time.monotonic()
        end, half = min(now + window, deadline), now + window / 2
        ask(v6, *servers.pop(0))
        while v6 not in got and (both or False not in got):
            now = time.monotonic()
            if now >= end:
                return
            if servers and now >= half:
                for ip, port in servers:
                    ask(v6, ip, port)
                servers = []
                continue
            udp.settimeout((half if servers else end) - now)
            try:
                reply, _ = udp.recvfrom(2048)
            except socket.timeout:
                continue
            except (ConnectionResetError, ConnectionRefusedError):
                continue  # Windows: an ICMP "port unreachable" on the next read; what came back stands
            for txn in _stun_success_txns(reply):
                hit = asked.get(txn)
                if hit is not None and hit[0] not in got:
                    got[hit[0]] = (setup + time.monotonic() - hit[1]) * 1000.0

    phase(False, timeout / 2)
    if False in got and not both:
        return got
    left = deadline - time.monotonic()
    if False in got:
        rtt = got[False] / 1000.0 - setup
        left = min(left, max(1.0, min(2 * rtt, timeout / 2)))
    phase(True, left)
    return got


def probe_udp_reach(proxy: ParsedProxy, timeout: float = 6.0, both: bool = True) -> UdpReach:
    """Which families the proxy carries UDP to (#179): SOCKS5 by UDP_ASSOCIATE,
    HTTP by bound UDP, HTTPS by bound UDP inside TLS (`probe_tls`). `both=False`
    stops at IPv4, which alone decides the launch; through SOCKS5, IPv6 is still
    asked when IPv4 stayed silent, and never before IPv4 is decided (#226)."""
    if proxy.scheme == "http":
        return _probe_bind(proxy, timeout, both)
    if proxy.scheme == "https":
        tls = probe_tls(proxy, timeout, both)
        return tls.udp if tls.trust else UdpReach(error=tls.error)
    if not proxy.is_socks5:
        return UdpReach()
    reach = _probe_socks5(proxy, timeout, both)
    return reach if reach.ms is not None else UdpReach(error="no UDP came back through the SOCKS5 relay")


def _probe_socks5(proxy: ParsedProxy, timeout: float, both: bool) -> UdpReach:
    started = time.monotonic()
    tcp = None
    try:
        tcp = socket.create_connection((proxy.host, proxy.port), timeout=timeout)

        # Greet: ver=5, nmethods=2, methods=[0x00 no-auth, 0x02 user/pass]
        tcp.sendall(bytes([0x05, 0x02, 0x00, 0x02]))
        g = tcp.recv(2)
        if len(g) < 2 or g[0] != 0x05:
            return UdpReach()
        if g[1] == 0x02:
            if not (proxy.username and proxy.password):
                return UdpReach()
            u = proxy.username.encode()
            p = proxy.password.encode()
            tcp.sendall(bytes([0x01, len(u)]) + u + bytes([len(p)]) + p)
            a = tcp.recv(2)
            if len(a) < 2 or a[1] != 0x00:
                return UdpReach()
        elif g[1] != 0x00:
            return UdpReach()

        # UDP_ASSOCIATE: ver=5, cmd=3, rsv=0, atyp=1, BND=0.0.0.0:0
        tcp.sendall(bytes([0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0]))
        r = tcp.recv(64)
        if len(r) < 10 or r[1] != 0x00:
            return UdpReach()

        atyp = r[3]
        if atyp == 0x01:
            relay_ip = ".".join(str(b) for b in r[4:8])
            relay_port = struct.unpack("!H", r[8:10])[0]
        elif atyp == 0x04 and len(r) >= 22:
            relay_ip = socket.inet_ntop(socket.AF_INET6, r[4:20])
            relay_port = struct.unpack("!H", r[20:22])[0]
        else:
            return UdpReach()
        if relay_ip in ("0.0.0.0", "::"):
            relay_ip = tcp.getpeername()[0]

        fam = socket.AF_INET6 if ":" in relay_ip else socket.AF_INET
        udp = socket.socket(fam, socket.SOCK_DGRAM)
        try:
            got = _stun_through_relay(udp, (relay_ip, relay_port), timeout, both, time.monotonic() - started)
        finally:
            udp.close()
        return UdpReach(v4_ms=got.get(False), v6_ms=got.get(True))
    except (OSError, socket.timeout):
        return UdpReach()
    finally:
        if tcp is not None:
            try: tcp.close()
            except Exception: pass


# ---- UDP through an HTTP proxy: bound UDP (draft-ietf-masque-connect-udp-listen-16) ----
#
# One tunnel for any number of targets: `GET /.well-known/masque/udp/%2A/%2A/` with
# `Connect-UDP-Bind: ?1`, answered 101 with the same header and `Proxy-Public-Address`. A
# COMPRESSION_ASSIGN registers a STUN server per context (2 for IPv4, 4 for IPv6), the proxy
# answers ACK or CLOSE, and the datagrams of a context carry only the payload. The capsules go
# right behind the request: nothing waits for the 101 or the ACK. A proxy that answers 400, or 101
# without Connect-UDP-Bind, does not bind (TunnelMate before bind, or someone else's): no UDP.

_MAX_HEAD = 16 * 1024
_BIND_PATH = "/.well-known/masque/udp/%2A/%2A/"
_CAPSULE_DATAGRAM, _ASSIGN, _ACK, _CLOSE = 0x00, 0x11, 0x12, 0x13
# Client contexts are even and start at 2.
_CTX_V4, _CTX_V6 = 2, 4


def _bare_host(host: str) -> str:
    return host.lstrip("[").rstrip("]")


def _bind_request(proxy: ParsedProxy) -> bytes:
    bare = _bare_host(proxy.host)
    authority = f"[{bare}]:{proxy.port}" if ":" in bare else f"{bare}:{proxy.port}"
    req = (f"GET {_BIND_PATH} HTTP/1.1\r\nHost: {authority}\r\n"
           "Connection: Upgrade\r\nUpgrade: connect-udp\r\nCapsule-Protocol: ?1\r\nConnect-UDP-Bind: ?1\r\n")
    if proxy.username or proxy.password:
        token = base64.b64encode(f"{proxy.username or ''}:{proxy.password or ''}".encode()).decode()
        req += f"Proxy-Authorization: Basic {token}\r\n"
    return (req + "\r\n").encode()


def _put_varint(v: int) -> bytes:
    if v < 1 << 6:
        return bytes([v])
    if v < 1 << 14:
        return struct.pack("!H", 0x4000 | v)
    if v < 1 << 30:
        return struct.pack("!I", 0x80000000 | v)
    return struct.pack("!Q", 0xC000000000000000 | v)


def _get_varint(buf, at: int) -> Optional[tuple[int, int]]:
    """(value, length) at `at`; None when `buf` holds only part of it."""
    if at >= len(buf):
        return None
    n = 1 << (buf[at] >> 6)
    if len(buf) < at + n:
        return None
    v = buf[at] & 0x3F
    for b in buf[at + 1:at + n]:
        v = (v << 8) | b
    return v, n


def _capsule(kind: int, body: bytes) -> bytes:
    return _put_varint(kind) + _put_varint(len(body)) + body


def _assign_capsule(ctx: int, ip: str, port: int) -> bytes:
    """COMPRESSION_ASSIGN of a compressed context: IP version, address, port."""
    addr = ipaddress.ip_address(_bare_host(ip))
    return _capsule(_ASSIGN, _put_varint(ctx) + bytes([addr.version]) + addr.packed + struct.pack("!H", port))


def _datagram_capsule(ctx: int, payload: bytes) -> bytes:
    return _capsule(_CAPSULE_DATAGRAM, _put_varint(ctx) + payload)


def _take_capsules(buf: bytearray) -> list[tuple[int, int, bytes]]:
    """Takes the complete capsules off the front of `buf`: (type, context ID, rest of the body).
    A capsule without a context ID (or of a type unknown here) comes with context -1."""
    out: list[tuple[int, int, bytes]] = []
    used = 0
    while True:
        kind = _get_varint(buf, used)
        if kind is None:
            break
        size = _get_varint(buf, used + kind[1])
        if size is None:
            break
        at = used + kind[1] + size[1]
        if len(buf) < at + size[0]:
            break
        body = bytes(buf[at:at + size[0]])
        ctx = _get_varint(body, 0) if kind[0] in (_CAPSULE_DATAGRAM, _ASSIGN, _ACK, _CLOSE) else None
        out.append((kind[0], ctx[0], body[ctx[1]:]) if ctx else (kind[0], -1, body))
        used = at + size[0]
    del buf[:used]
    return out


def _sf_true(values: list[str]) -> bool:
    """A Boolean structured field set to true: one field line, `?1` (parameters ignored)."""
    return len(values) == 1 and values[0].split(";", 1)[0].strip() == "?1"


def _bind_answer(buf: bytes) -> Optional[tuple[int, dict[str, list[str]], bytes]]:
    """The answer to the bind request so far: None until the head is complete, else (status,
    headers by lower-case name, the bytes behind the head)."""
    end = buf.find(b"\r\n\r\n")
    if end < 0:
        if len(buf) > _MAX_HEAD:
            raise ConnectionError("the proxy answered the bind request with an oversized head")
        return None
    lines = buf[:end].decode("latin-1").split("\r\n")
    words = lines[0].split()
    if len(words) < 2 or not words[0].startswith("HTTP/") or not words[1].isdigit():
        raise ConnectionError("the proxy's answer to the bind request is not HTTP")
    headers: dict[str, list[str]] = {}
    for line in lines[1:]:
        name, sep, value = line.partition(":")
        if sep:
            headers.setdefault(name.strip().lower(), []).append(value.strip())
    return int(words[1]), headers, buf[end + 4:]


def _bind_opened(status: int, headers: dict[str, list[str]]) -> Optional[str]:
    """Checks a complete answer; the Proxy-Public-Address of an open tunnel, or ConnectionError."""
    if status == 101:
        if not _sf_true(headers.get("connect-udp-bind", [])):
            raise ConnectionError("the proxy does not bind UDP: it answered 101 without Connect-UDP-Bind")
        public = headers.get("proxy-public-address", [None])[0]
        return public.strip('"') if public else None
    if status == 407:
        raise ConnectionError("the proxy did not accept the login for UDP (HTTP 407)")
    if status == 400:
        raise ConnectionError("the proxy does not bind UDP (HTTP 400): TunnelMate before bind, or another proxy")
    raise ConnectionError(f"the proxy does not relay UDP: the bind request answered HTTP {status}")


def _stun_request(txn: bytes) -> bytes:
    return b"\x00\x01\x00\x00" + _STUN_MAGIC + txn


def _is_stun_success(d: bytes, txn: bytes) -> bool:
    return len(d) >= 20 and d[:2] == b"\x01\x01" and d[4:8] == _STUN_MAGIC and d[8:20] == txn


def _bind_asks(both: bool) -> dict[bool, tuple[str, int]]:
    """The STUN server per family: IPv4 always, IPv6 with `both`, as in the launcher."""
    asks = {False: _STUN_TARGETS[0]}
    if both:
        asks[True] = _STUN_TARGETS_V6[0]
    return asks


def _bind_probe_on(stream, proxy: ParsedProxy, asks: dict[bool, tuple[str, int]], timeout: float,
                   started: float) -> tuple[Optional[int], UdpReach]:
    """A bind tunnel on `stream` (a plain or TLS socket): one STUN Binding per family in a context
    of its own. (HTTP status of the answer or None, what came back)."""
    ctxs: dict[int, tuple[bool, bytes, bytes]] = {}   # context -> (IPv6, txn, DATAGRAM capsule)
    out = _bind_request(proxy)
    for v6, (ip, port) in asks.items():
        ctx = _CTX_V6 if v6 else _CTX_V4
        txn = secrets.token_bytes(12)
        ctxs[ctx] = (v6, txn, _datagram_capsule(ctx, _stun_request(txn)))
        out += _assign_capsule(ctx, ip, port) + ctxs[ctx][2]
    status: Optional[int] = None
    try:
        stream.sendall(out)
        head = b""
        deadline = time.monotonic() + timeout
        while True:
            answer = _bind_answer(head)
            if answer is not None:
                break
            left = deadline - time.monotonic()
            if left <= 0:
                raise ConnectionError("no answer to the bind request")
            stream.settimeout(left)
            try:
                chunk = stream.recv(4096)
            except socket.timeout:
                raise ConnectionError("no answer to the bind request") from None
            if not chunk:
                raise ConnectionError("the proxy closed the connection instead of answering the bind request")
            head += chunk
        status, headers, rest = answer
        public = _bind_opened(status, headers)

        inbox = bytearray(rest)
        got: dict[bool, float] = {}
        refused: dict[bool, str] = {}
        sent = time.monotonic()
        # A lost datagram is sent once more (never the ASSIGN: a second one is a protocol error).
        resend_at: Optional[float] = sent + min(timeout / 4, 1.2)
        end = sent + min(timeout, 3.0)
        pending = lambda: [c for c, (v6, _, _) in ctxs.items() if v6 not in got and v6 not in refused]
        while pending():
            for kind, ctx, body in _take_capsules(inbox):
                if ctx not in ctxs:
                    continue
                v6, txn, _ = ctxs[ctx]
                if kind == _CLOSE and v6 not in got:
                    ip, port = asks[v6]
                    refused[v6] = f"the proxy refused UDP to {ip}:{port} (COMPRESSION_CLOSE)"
                elif kind == _CAPSULE_DATAGRAM and v6 not in got and _is_stun_success(body, txn):
                    got[v6] = (time.monotonic() - started) * 1000.0
            if not pending():
                break
            now = time.monotonic()
            if now >= end:
                break
            if resend_at is not None and now >= resend_at:
                resend_at = None
                stream.sendall(b"".join(ctxs[c][2] for c in pending()))
                continue
            stream.settimeout((end if resend_at is None else min(resend_at, end)) - now)
            try:
                chunk = stream.recv(4096)
            except socket.timeout:
                continue
            if not chunk:
                break
            inbox += chunk
        if not got:
            why = refused.get(False) or refused.get(True) or "no UDP came back through the proxy's bind tunnel"
            return status, UdpReach(error=why, public_address=public)
        return status, UdpReach(v4_ms=got.get(False), v6_ms=got.get(True), public_address=public)
    except ConnectionError as e:
        return status, UdpReach(error=str(e))
    except OSError as e:
        return status, UdpReach(error=f"the UDP tunnel broke: {e}")


def _probe_bind(proxy: ParsedProxy, timeout: float, both: bool) -> UdpReach:
    """One bind tunnel over plain TCP; IPv6 only with `both`, as in the launcher."""
    started = time.monotonic()
    try:
        tcp = socket.create_connection((_bare_host(proxy.host), proxy.port), timeout=timeout)
    except socket.timeout:
        return UdpReach(error="connect timeout")
    except OSError as e:
        return UdpReach(error=f"connect: {e}")
    with tcp:
        tcp.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        return _bind_probe_on(tcp, proxy, _bind_asks(both), timeout, started)[1]


# ---- TLS to an HTTP proxy on the same port (CONTRACT §2) ----

@dataclass(frozen=True)
class TlsReach:
    """TLS to an HTTP proxy on its own port: the handshake, the certificate (proxy_tls.py) and an
    HTTP answer inside, with UDP by bind inside TLS as the engine would send it."""
    ok: bool = False
    # TCP connect + TLS handshake, ms.
    ms: Optional[float] = None
    # Whose root the chain led to: "shardx" or "public" (someone else's proxy).
    trust: Optional[str] = None
    # Why TLS is not usable; None when it is.
    error: Optional[str] = None
    udp: UdpReach = field(default_factory=UdpReach)


def probe_tls(proxy: ParsedProxy, timeout: float = 6.0, both: bool = True,
              sticky_path: Optional[Path] = None) -> TlsReach:
    """TLS to an HTTP(S) proxy on its port, the certificate checked by the ShardX rules
    (proxy_tls.connect), then the bind request inside TLS. `ok` once the proxy answered HTTP
    inside TLS and took the login. `sticky_path`: proxy_tls_sticky.json (default: the SDK's
    data folder); a ShardX chain raises the floor in it."""
    if proxy.scheme not in ("http", "https"):
        return TlsReach(error="TLS to the proxy is for HTTP proxies")
    started = time.monotonic()
    try:
        sock, trust = _tls.connect(proxy.host, proxy.port, timeout, sticky_path=sticky_path)
    except _tls.ProxyTlsError as e:
        return TlsReach(error=str(e))
    ms = (time.monotonic() - started) * 1000.0
    with sock:
        status, udp = _bind_probe_on(sock, proxy, _bind_asks(both), timeout, started)
    if status is None:
        return TlsReach(ms=ms, trust=trust, error=f"no HTTP answer inside TLS: {udp.error}", udp=udp)
    if status == 407:
        return TlsReach(ms=ms, trust=trust, error="the proxy did not accept the login (HTTP 407)", udp=udp)
    return TlsReach(ok=True, ms=ms, trust=trust, udp=udp)


def proxy_ssl_context(proxy: ParsedProxy):
    """For an HTTP client through an `https://` proxy: the TLS context of the connection to the
    proxy, checked as `probe_tls` checks it (proxy_tls.proxy_ssl_context). None otherwise."""
    if proxy.scheme != "https":
        return None
    return _tls.proxy_ssl_context(proxy.tls_sticky_path)


def proxy_tls_args(sticky_path: Optional[Path] = None) -> list[str]:
    """The engine's switches for TLS to the proxy: the sticky floor, and the roots of
    SHARDX_PROXY_TLS_ROOTS (as base64 of the file: the engine reads no paths) when set."""
    args = [_tls.read_sticky(sticky_path).floor_arg()]
    roots = _tls.roots_pem_arg()
    if roots:
        args.append(roots)
    return args


# An engine without the ShardX proxy roots checks an https:// proxy against the system roots and
# refuses ours: an http:// proxy goes to it without TLS.
ENGINE_WITHOUT_PROXY_ROOTS = ("this engine does not check the ShardX proxy roots (an older build refuses "
                              "https:// to the proxy): going without TLS; update the engine for TLS")


def probe_proxy(parsed: ParsedProxy, proxy_tls: Optional[bool], timeout: float,
                sticky_path: Optional[Path] = None, both: bool = False,
                engine_tls: bool = True) -> tuple[UdpReach, bool, Optional[TlsReach]]:
    """The UDP the launch can count on and whether the engine gets TLS to the proxy:
    (UDP, TLS, the TLS check or None). An `https://` proxy and `proxy_tls=True` are TLS
    whatever the check says (the engine checks the certificate itself and refuses a bad
    one); `False` is plain; `None` asks both side by side and takes TLS when it passed.
    `engine_tls`: the engine checks the ShardX proxy roots (engine_caps.checks_proxy_roots);
    without them an http:// proxy stays plain whatever `proxy_tls` says, and the check says
    why. `both`: IPv6 too (the launch needs IPv4 only)."""
    if parsed.scheme == "socks5":
        return probe_udp_reach(parsed, timeout=timeout, both=both), False, None
    if parsed.scheme == "http" and not engine_tls and proxy_tls is not False:
        return probe_udp_reach(parsed, timeout=timeout, both=both), False, TlsReach(error=ENGINE_WITHOUT_PROXY_ROOTS)
    if parsed.scheme == "https" or proxy_tls:
        tls = probe_tls(parsed, timeout, both=both, sticky_path=sticky_path)
        return (tls.udp if tls.trust else UdpReach(error=tls.error)), True, tls
    if proxy_tls is False:
        return probe_udp_reach(parsed, timeout=timeout, both=both), False, None
    with ThreadPoolExecutor(max_workers=2) as pool:
        plain = pool.submit(probe_udp_reach, parsed, timeout, both)
        tls_f = pool.submit(probe_tls, parsed, timeout, both, sticky_path)
    tls = tls_f.result()
    if tls.ok:
        return tls.udp, True, tls
    return plain.result(), False, tls
