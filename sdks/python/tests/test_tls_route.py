"""With TLS to the proxy, the SDK's own requests before the launch (geo, Widevine) go to the proxy
over TLS too, its certificate checked as the probe checks it, while the sites behind it keep the
ordinary public roots. A fake TLS proxy on loopback with the test CA of fixtures/proxy_tls.

Needs httpx (a dependency of the package); skipped without it.
Live: SHARDX_TEST_TLS_ROUTE_PROXY=host:port:user:pass python3 -m unittest test_tls_route"""
import base64
import importlib
import json
import os
import socket
import ssl
import sys
import tempfile
import threading
import types
import unittest
from pathlib import Path
from unittest import mock

try:
    import httpx  # noqa: F401
    # Other tests stand an empty module in for httpx when it is missing.
    HAS_HTTPX = hasattr(httpx, "Proxy")
except ImportError:
    HAS_HTTPX = False

PKG = Path(__file__).resolve().parents[1] / "shardx"
FIX = Path(__file__).resolve().parent / "fixtures" / "proxy_tls"

if HAS_HTTPX:
    # geo.py, widevine.py, proxy.py, proxy_tls.py as a package of their own: no browser driver needed.
    _pkg = types.ModuleType("shardx_route")
    _pkg.__path__ = [str(PKG)]
    sys.modules["shardx_route"] = _pkg
    proxy = importlib.import_module("shardx_route.proxy")
    geo = importlib.import_module("shardx_route.geo")
    widevine = importlib.import_module("shardx_route.widevine")
    tls = importlib.import_module("shardx_route.proxy_tls")

GEO = {"status": "success", "query": "203.0.113.77", "country": "Netherlands", "countryCode": "NL",
       "regionName": "NH", "city": "Amsterdam", "isp": "Test", "timezone": "Europe/Amsterdam", "lat": 52.4, "lon": 4.9}


def server_ctx(bundle: str) -> ssl.SSLContext:
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(FIX / f"{bundle}.pem")
    return ctx


class FakeTlsProxy:
    """TLS on its port (the `proxy` bundle); a forward request or a CONNECT to port 80 is answered
    with the geo JSON; inside a CONNECT to port 443 it plays the site with the `site` bundle, which
    the client must refuse: the site is checked with the public roots, not the ShardX ones."""

    def __init__(self, proxy_bundle="a_g1", site_bundle="a_g1", login=("u", "p")):
        self.auth = "Proxy-Authorization: Basic " + base64.b64encode(":".join(login).encode()).decode()
        self.ctx, self.site = server_ctx(proxy_bundle), server_ctx(site_bundle)
        self.requests, self.site_refused, self.tls = [], [], 0
        self.srv = socket.socket()
        self.srv.bind(("127.0.0.1", 0))
        self.srv.listen(8)
        threading.Thread(target=self._serve, daemon=True).start()

    def proxy(self):
        return proxy.ParsedProxy("http", "127.0.0.1", self.srv.getsockname()[1], "u", "p")

    def _serve(self):
        while True:
            try:
                c, _ = self.srv.accept()
            except OSError:
                return
            threading.Thread(target=self._one, args=(c,), daemon=True).start()

    @staticmethod
    def _head(c) -> str:
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = c.recv(4096)
            if not chunk:
                break
            buf += chunk
        return buf.split(b"\r\n\r\n", 1)[0].decode("latin-1")

    def _one(self, raw):
        c = raw
        try:
            c.settimeout(5)
            c = self.ctx.wrap_socket(raw, server_side=True)
            self.tls += 1
            head = self._head(c)
            lines = head.split("\r\n")
            self.requests.append((lines[0], self.auth in lines))
            body = json.dumps(GEO).encode()
            answer = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: %d\r\nConnection: close\r\n\r\n" % len(body) + body
            if lines[0].startswith("CONNECT ") and lines[0].split()[1].endswith(":443"):
                c.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
                self._play_site(c)
            elif lines[0].startswith("CONNECT "):
                c.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
                self.requests.append((self._head(c).split("\r\n")[0], None))
                c.sendall(answer)
            else:
                c.sendall(answer)
        except (OSError, ValueError):
            pass
        finally:
            c.close()

    def _play_site(self, c):
        inc, out = ssl.MemoryBIO(), ssl.MemoryBIO()
        obj = self.site.wrap_bio(inc, out, server_side=True)
        while True:
            try:
                obj.do_handshake()
                self.site_refused.append(False)
                return
            except ssl.SSLWantReadError:
                if out.pending:
                    c.sendall(out.read())
                data = c.recv(65536)
                if not data:
                    self.site_refused.append(True)
                    return
                inc.write(data)
            except ssl.SSLError:
                self.site_refused.append(True)
                return

    def close(self):
        self.srv.close()


@unittest.skipUnless(HAS_HTTPX, "needs httpx")
@unittest.skipUnless(sys.version_info >= (3, 10) and ssl.HAS_TLSv1_3, "needs the verified chain (Python 3.10+) and TLS 1.3")
class TlsRouteTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.sticky = Path(self.tmp.name) / "proxy_tls_sticky.json"
        self.env = mock.patch.dict(os.environ, {tls.ROOTS_ENV: str(FIX / "roots.pem")})
        self.env.start()

    def tearDown(self):
        self.env.stop()
        self.tmp.cleanup()

    def test_tls_turns_the_route_into_an_https_proxy(self):
        p = proxy.parse_proxy("http://u:p@10.0.0.1:8080")
        r = p.via_tls(self.sticky)
        self.assertEqual((r.scheme, r.tls_sticky_path), ("https", self.sticky))
        self.assertEqual(r.to_arg(), "https://u:p@10.0.0.1:8080")
        self.assertIsNone(proxy.proxy_ssl_context(p), "a plain proxy keeps httpx's own handling")
        self.assertIsNotNone(proxy.proxy_ssl_context(r))

    def test_geo_goes_to_the_proxy_over_tls_with_the_login(self):
        f = FakeTlsProxy()
        try:
            g = geo.geo_check_via(f.proxy().via_tls(self.sticky))
        finally:
            f.close()
        self.assertEqual((g.ip, g.country_code, g.timezone), ("203.0.113.77", "NL", "Europe/Amsterdam"))
        self.assertEqual(f.tls, 1)
        self.assertTrue(f.requests[0][0].startswith("GET http://ip-api.com/json/"), f.requests)
        self.assertTrue(f.requests[0][1], "the login went inside TLS")
        self.assertEqual(tls.read_sticky(self.sticky), tls.Sticky(False, 1), "a ShardX chain raises the floor")

    def test_a_refused_proxy_certificate_sends_nothing(self):
        f = FakeTlsProxy(proxy_bundle="a_g1_other_ip")
        try:
            with self.assertRaises(httpx.ConnectError) as ctx:
                geo.geo_check_via(f.proxy().via_tls(self.sticky))
        finally:
            f.close()
        self.assertIn("certificate", str(ctx.exception).lower())
        self.assertEqual(f.requests, [])

    def test_the_floor_holds_for_these_requests_too(self):
        tls.write_sticky(self.sticky, tls.Sticky(False, 2))
        f = FakeTlsProxy()
        try:
            with self.assertRaises(httpx.ConnectError) as ctx:
                geo.geo_check_via(f.proxy().via_tls(self.sticky))
        finally:
            f.close()
        self.assertIn("generation 1 is older than 2", str(ctx.exception))
        self.assertEqual(f.requests, [])

    def test_widevine_goes_through_the_tls_proxy_and_google_keeps_the_public_roots(self):
        f = FakeTlsProxy()
        try:
            with self.assertRaises(widevine.WidevineError) as ctx:
                widevine.fetch_widevine(f.proxy().via_tls(self.sticky), "158.0.8127.36", None,
                                        Path(self.tmp.name) / "cdm", False)
        finally:
            f.close()
        self.assertEqual(f.requests[0], ("CONNECT update.googleapis.com:443 HTTP/1.1", True))
        # The ShardX chain is fine for the proxy and nothing for Google's name.
        self.assertEqual(f.site_refused, [True])
        self.assertIn("CERTIFICATE_VERIFY_FAILED", str(ctx.exception))

    def test_a_plain_proxy_stays_plain(self):
        srv = socket.socket()
        srv.bind(("127.0.0.1", 0))
        srv.listen(1)
        got = {}

        def serve():
            c, _ = srv.accept()
            got["first"] = c.recv(1)
            body = json.dumps(GEO).encode()
            c.recv(65536)
            c.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n" % len(body) + body)
            c.close()

        threading.Thread(target=serve, daemon=True).start()
        try:
            g = geo.geo_check_via(proxy.ParsedProxy("http", "127.0.0.1", srv.getsockname()[1], "u", "p"))
        finally:
            srv.close()
        self.assertEqual(g.ip, "203.0.113.77")
        self.assertEqual(got["first"], b"G", "plain HTTP, no TLS record")


@unittest.skipUnless(HAS_HTTPX and os.environ.get("SHARDX_TEST_TLS_ROUTE_PROXY"),
                     "needs httpx and SHARDX_TEST_TLS_ROUTE_PROXY=host:port:user:pass")
class LiveTest(unittest.TestCase):
    def test_geo_and_widevine_through_the_live_proxy_over_tls(self):
        host, port, user, password = os.environ["SHARDX_TEST_TLS_ROUTE_PROXY"].split(":", 3)
        p = proxy.ParsedProxy("http", host, int(port), user, password)
        with tempfile.TemporaryDirectory() as d:
            route = p.via_tls(Path(d) / "proxy_tls_sticky.json")
            g = geo.geo_check_via(route)
            print(f"\nlive geo over TLS: {g.country_code} {g.timezone} via {g.provider}", file=sys.stderr)
            self.assertTrue(g.ip)
            self.assertGreaterEqual(tls.read_sticky(route.tls_sticky_path).min_generation, 1)
            v = widevine.fetch_widevine(route, "158.0.8127.36", None, Path(d) / "cdm", False)
            print(f"live Widevine over TLS: {v}", file=sys.stderr)
            self.assertTrue(v)
            self.assertTrue(widevine.cdm_version_of(Path(d) / "cdm"))


if __name__ == "__main__":
    unittest.main()
