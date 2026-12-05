"""UDP through an HTTP proxy: bound UDP (draft-ietf-masque-connect-udp-listen-16), the request and
the capsules; a fake proxy on loopback, plain or behind TLS.

Live, against a real proxy: SHARDX_TEST_HTTP_PROXY=host:port:user:pass python3 -m unittest test_connect_udp"""
import base64
import importlib.util
import ipaddress
import os
import socket
import struct
import sys
import threading
import unittest
from pathlib import Path

# proxy.py is stdlib only: loaded alone, without the package's browser driver.
_spec = importlib.util.spec_from_file_location("shardx_proxy_cu", Path(__file__).resolve().parents[1] / "shardx" / "proxy.py")
proxy = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = proxy
_spec.loader.exec_module(proxy)

MAGIC = b"\x21\x12\xa4\x42"
PUBLIC = "203.0.113.9:40000"


def entry(user=None, password=None, host="127.0.0.1", port=1):
    return proxy.ParsedProxy("http", host, port, user, password)


class FakeBindProxy:
    """A bind tunnel per request, as TunnelMate serves it: ACK for an IPv4 target, CLOSE for an
    IPv6 one when `v6` is off; STUN answered by the proxy itself after an unknown capsule. A wrong
    login gets 407, `bind=False` the 400 of a proxy without bind. `drop` loses that many datagrams
    first; `tls` wraps every connection with that server context, and with `plain_too` only those
    whose first byte is a TLS handshake record, as TunnelMate tells them apart on one port."""

    def __init__(self, login=("u", "p"), bind=True, v6=True, drop=0, tls=None, bind_header=True, plain_too=False):
        self.auth = "Basic " + base64.b64encode(":".join(login).encode()).decode()
        self.bind, self.v6, self.drop, self.tls, self.bind_header = bind, v6, drop, tls, bind_header
        self.plain_too = plain_too
        self.heads, self.assigns, self.datagrams = [], [], 0
        self.tls_heads = 0
        self.srv = socket.socket()
        self.srv.bind(("127.0.0.1", 0))
        self.srv.listen(8)
        threading.Thread(target=self._serve, daemon=True).start()

    @property
    def port(self) -> int:
        return self.srv.getsockname()[1]

    def url(self, user="u", password="p", scheme="http") -> str:
        return f"{scheme}://{user}:{password}@127.0.0.1:{self.port}"

    def _serve(self):
        while True:
            try:
                c, _ = self.srv.accept()
            except OSError:
                return
            threading.Thread(target=self._tunnel, args=(c,), daemon=True).start()

    def _tunnel(self, c):
        try:
            c.settimeout(5)
            if self.tls is not None and (not self.plain_too or c.recv(1, socket.MSG_PEEK) == b"\x16"):
                c = self.tls.wrap_socket(c, server_side=True)
                self.tls_heads += 1
            c.settimeout(None)
            self._serve_tunnel(c)
        except (OSError, ValueError):
            pass
        finally:
            c.close()

    def _serve_tunnel(self, c):
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = c.recv(4096)
            if not chunk:
                return
            buf += chunk
        head, _, rest = buf.partition(b"\r\n\r\n")
        lines = head.decode().split("\r\n")
        self.heads.append(lines)
        if f"Proxy-Authorization: {self.auth}" not in lines:
            c.sendall(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
            return
        if not self.bind or "Connect-UDP-Bind: ?1" not in lines:
            c.sendall(b"HTTP/1.1 400 Bad Request\r\n\r\n")
            return
        answer = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: connect-udp\r\nCapsule-Protocol: ?1\r\n"
        if self.bind_header:
            answer += "Connect-UDP-Bind: ?1\r\n"
        c.sendall((answer + f'Proxy-Public-Address: "{PUBLIC}"\r\n\r\n').encode())
        inbox = bytearray(rest)
        open_ctx = set()
        while True:
            for kind, ctx, body in proxy._take_capsules(inbox):
                if kind == 0x11:
                    version = body[0]
                    n = 4 if version == 4 else 16
                    ip = ipaddress.ip_address(body[1:1 + n])
                    port = struct.unpack("!H", body[1 + n:3 + n])[0]
                    self.assigns.append((ctx, str(ip), port))
                    if version == 6 and not self.v6:
                        c.sendall(proxy._capsule(0x13, proxy._put_varint(ctx)))
                    else:
                        open_ctx.add(ctx)
                        c.sendall(proxy._capsule(0x12, proxy._put_varint(ctx)))
                elif kind == 0 and ctx in open_ctx:
                    self.datagrams += 1
                    if self.drop > 0:
                        self.drop -= 1
                        continue
                    reply = b"\x01\x01\x00\x00" + MAGIC + body[8:20]
                    c.sendall(b"\x2a\x01z" + proxy._datagram_capsule(ctx, reply))
            chunk = c.recv(4096)
            if not chunk:
                return
            inbox += chunk

    def close(self):
        self.srv.close()


class RequestTest(unittest.TestCase):
    def test_the_bind_request_asks_for_any_target_with_the_login(self):
        req = proxy._bind_request(entry("u", "p")).decode()
        self.assertTrue(req.startswith("GET /.well-known/masque/udp/%2A/%2A/ HTTP/1.1\r\nHost: 127.0.0.1:1\r\n"), req)
        for header in ("Connection: Upgrade", "Upgrade: connect-udp", "Capsule-Protocol: ?1", "Connect-UDP-Bind: ?1",
                       "Proxy-Authorization: Basic dTpw"):
            self.assertIn(header + "\r\n", req)
        self.assertTrue(req.endswith("\r\n\r\n"))
        self.assertNotIn("Proxy-Authorization", proxy._bind_request(entry()).decode())

    def test_an_ipv6_proxy_goes_in_brackets(self):
        req = proxy._bind_request(entry(host="2001:db8::1", port=8080)).decode()
        self.assertIn("\r\nHost: [2001:db8::1]:8080\r\n", req)


class CapsuleTest(unittest.TestCase):
    def test_assign_carries_the_family_the_address_and_the_port(self):
        self.assertEqual(proxy._assign_capsule(2, "74.125.250.129", 19302),
                         bytes([0x11, 8, 2, 4, 74, 125, 250, 129]) + struct.pack("!H", 19302))
        v6 = proxy._assign_capsule(4, "2001:db8::1", 3478)
        self.assertEqual(v6[:4], bytes([0x11, 20, 4, 6]))
        self.assertEqual(v6[4:20], ipaddress.ip_address("2001:db8::1").packed)
        self.assertEqual(v6[20:], struct.pack("!H", 3478))

    def test_datagrams_carry_the_context_and_only_the_payload(self):
        self.assertEqual(proxy._datagram_capsule(2, b"ping"), b"\x00\x05\x02ping")

    def test_capsules_round_trip_with_their_context_and_unknown_ones_pass_by(self):
        big = bytes([7]) * 300
        buf = bytearray(b"\x2a\x03xyz")  # an unknown capsule
        buf += proxy._capsule(0x12, b"\x02") + proxy._datagram_capsule(2, b"ping") + proxy._datagram_capsule(4, big)
        buf += proxy._capsule(0x13, b"\x04")
        tail = proxy._datagram_capsule(2, b"cut")
        buf += tail[:3]
        self.assertEqual(proxy._take_capsules(buf),
                         [(0x2a, -1, b"xyz"), (0x12, 2, b""), (0, 2, b"ping"), (0, 4, big), (0x13, 4, b"")])
        self.assertEqual(bytes(buf), tail[:3])
        buf += tail[3:]
        self.assertEqual(proxy._take_capsules(buf), [(0, 2, b"cut")])
        self.assertEqual(buf, bytearray())

    def test_varints_of_every_length(self):
        for v in (0, 63, 64, 16383, 16384, (1 << 30) - 1, 1 << 30):
            enc = proxy._put_varint(v)
            self.assertEqual(proxy._get_varint(enc, 0), (v, len(enc)))
        self.assertIsNone(proxy._get_varint(b"\x40", 0))


class AnswerTest(unittest.TestCase):
    def test_a_101_needs_connect_udp_bind_and_gives_the_public_address(self):
        status, headers, rest = proxy._bind_answer(
            b'HTTP/1.1 101 Switching Protocols\r\nConnect-UDP-Bind: ?1\r\nProxy-Public-Address: "198.51.100.4:5000"\r\n\r\n\x12\x01\x02')
        self.assertEqual((status, rest), (101, b"\x12\x01\x02"))
        self.assertEqual(proxy._bind_opened(status, headers), "198.51.100.4:5000")
        self.assertIsNone(proxy._bind_answer(b"HTTP/1.1 101 Switching"))

    def test_anything_else_says_why(self):
        for reply, want in ((b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: connect-udp\r\n\r\n", "101 without Connect-UDP-Bind"),
                            (b"HTTP/1.1 101 Switching Protocols\r\nConnect-UDP-Bind: ?0\r\n\r\n", "101 without Connect-UDP-Bind"),
                            (b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n", "did not accept the login for UDP (HTTP 407)"),
                            (b"HTTP/1.1 400 Bad Request\r\n\r\n", "does not bind UDP (HTTP 400)"),
                            (b"HTTP/1.1 502 Bad Gateway\r\n\r\n", "answered HTTP 502")):
            with self.assertRaises(ConnectionError) as ctx:
                proxy._bind_opened(*proxy._bind_answer(reply)[:2])
            self.assertIn(want, str(ctx.exception))
        with self.assertRaises(ConnectionError):
            proxy._bind_answer(b"SSH-2.0-OpenSSH\r\n\r\n")


class ProbeTest(unittest.TestCase):
    def probe(self, f, both=True, **kw):
        try:
            return proxy.probe_udp_reach(proxy.parse_proxy(f.url(**kw)), timeout=3.0, both=both)
        finally:
            f.close()

    def test_one_tunnel_carries_both_families_in_contexts_2_and_4(self):
        f = FakeBindProxy()
        r = self.probe(f)
        self.assertEqual(r.families, ["ipv4", "ipv6"], r.error)
        self.assertTrue(r.quic and r.webrtc)
        self.assertIsNone(r.error)
        self.assertEqual(r.public_address, PUBLIC)
        self.assertEqual(len(f.heads), 1)
        self.assertEqual(f.heads[0][0], "GET /.well-known/masque/udp/%2A/%2A/ HTTP/1.1")
        self.assertEqual(f.assigns, [(2, "74.125.250.129", 19302), (4, "2001:4860:4864:5:8000::1", 19302)])

    def test_the_launch_asks_ipv4_only(self):
        f = FakeBindProxy()
        r = self.probe(f, both=False)
        self.assertEqual(r.families, ["ipv4"])
        self.assertEqual(f.assigns, [(2, "74.125.250.129", 19302)])

    def test_a_closed_ipv6_context_leaves_ipv4(self):
        f = FakeBindProxy(v6=False)
        r = self.probe(f)
        self.assertEqual(r.families, ["ipv4"])
        self.assertTrue(r.webrtc)

    def test_a_lost_datagram_is_sent_once_more(self):
        f = FakeBindProxy(drop=1)
        r = self.probe(f, both=False)
        self.assertEqual(r.families, ["ipv4"], r.error)
        self.assertEqual(f.datagrams, 2)
        self.assertEqual(len(f.assigns), 1, "the context is assigned once")

    def test_a_wrong_login_is_no_udp_and_says_407(self):
        r = self.probe(FakeBindProxy(), password="x")
        self.assertEqual(r.families, [])
        self.assertFalse(r.quic or r.webrtc)
        self.assertIn("HTTP 407", r.error)

    def test_a_proxy_without_bind_is_no_udp(self):
        r = self.probe(FakeBindProxy(bind=False))
        self.assertEqual(r.families, [])
        self.assertIn("HTTP 400", r.error)
        r = self.probe(FakeBindProxy(bind_header=False))
        self.assertIn("without Connect-UDP-Bind", r.error)

    def test_nothing_listening_says_so(self):
        r = proxy.probe_udp_reach(proxy.parse_proxy("http://127.0.0.1:1"), timeout=2.0)
        self.assertEqual(r.families, [])
        self.assertIn("connect", r.error)


@unittest.skipUnless(os.environ.get("SHARDX_TEST_HTTP_PROXY"), "needs SHARDX_TEST_HTTP_PROXY=host:port:user:pass")
class LiveTest(unittest.TestCase):
    def test_a_live_proxy_relays_stun(self):
        host, port, user, password = os.environ["SHARDX_TEST_HTTP_PROXY"].split(":", 3)
        r = proxy.probe_udp_reach(entry(user, password, host, int(port)), both=True)
        ms = {f: round(m) for f, m in (("v4", r.v4_ms), ("v6", r.v6_ms)) if m is not None}
        print(f"\nlive bind: {ms} ms, {r.families}, public {r.public_address}, {r.error}", file=sys.stderr)
        self.assertTrue(r.webrtc, r.error)
        bad = proxy.probe_udp_reach(entry(user, password + "x", host, int(port)), both=False)
        self.assertIn("407", bad.error or "")


if __name__ == "__main__":
    unittest.main()
