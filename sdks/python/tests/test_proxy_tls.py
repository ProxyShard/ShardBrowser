"""TLS to an HTTP proxy (CONTRACT §2): the chain to the ShardX roots and the irreversible switch of
client.rs, against a TLS server on loopback with the test CA of fixtures/proxy_tls (gen.sh):
roots A (primary) and B (backup), intermediates G1/G2/G3/G5, a stranger's root.

Live: SHARDX_TEST_TLS_PROXY=host:port:user:pass python3 -m unittest test_proxy_tls — on the built-in
roots, or on a stand's with SHARDX_PROXY_TLS_ROOTS=roots.pem."""
import base64
import os
import ssl
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from test_connect_udp import PUBLIC, FakeBindProxy, proxy

tls = proxy._tls
FIX = Path(__file__).resolve().parent / "fixtures" / "proxy_tls"
NEEDS_CHAIN = sys.version_info < (3, 10) or not ssl.HAS_TLSv1_3


def der(name: str, i: int = 0) -> bytes:
    return tls.pem_certificates((FIX / f"{name}.pem").read_text())[i]


def server_ctx(bundle: str, max_tls12: bool = False) -> ssl.SSLContext:
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(FIX / f"{bundle}.pem")
    ctx.set_alpn_protocols(["h2", "http/1.1"])
    if max_tls12:
        ctx.maximum_version = ssl.TLSVersion.TLSv1_2
    return ctx


class Base(unittest.TestCase):
    roots = "roots.pem"

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.sticky = Path(self.tmp.name) / "proxy_tls_sticky.json"
        env = {tls.ROOTS_ENV: str(FIX / self.roots)} if self.roots else {}
        self.env = mock.patch.dict(os.environ, env)
        self.env.start()
        if not self.roots:
            os.environ.pop(tls.ROOTS_ENV, None)

    def tearDown(self):
        self.env.stop()
        self.tmp.cleanup()

    def connect(self, bundle: str, **kw):
        f = FakeBindProxy(tls=server_ctx(bundle, **kw))
        try:
            s, trust = tls.connect("127.0.0.1", f.port, 3.0, sticky_path=self.sticky)
            s.close()
            return trust
        finally:
            f.close()

    def refused(self, bundle: str, want: str, **kw):
        with self.assertRaises(tls.ProxyTlsError) as ctx:
            self.connect(bundle, **kw)
        self.assertIn(want, str(ctx.exception))

    def floor(self):
        return tls.read_sticky(self.sticky)


class PiecesTest(unittest.TestCase):
    def test_generation_in_the_name(self):
        self.assertEqual(tls.generation_of("ShardX Proxy Intermediate G12"), 12)
        self.assertIsNone(tls.generation_of("ShardX Proxy Intermediate"))
        self.assertIsNone(tls.generation_of("Something else"))
        self.assertIsNone(tls.generation_of("ShardX Proxy Intermediate G-1"))
        self.assertIsNone(tls.generation_of("ShardX Proxy Intermediate G99999999999"))

    def test_the_subject_common_name_is_read_from_der(self):
        self.assertEqual(tls.subject_cn(der("a_g1", 1)), "ShardX Proxy Intermediate G1")
        self.assertEqual(tls.subject_cn(der("a_g1", 0)), "proxy")
        self.assertEqual(tls.subject_cn(der("root_b")), "Test Proxy Root B")
        self.assertIsNone(tls.subject_cn(b"\x30\x03\x02\x01\x00"))

    def test_the_sticky_file_only_goes_up(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "sub" / "proxy_tls_sticky.json"
            self.assertEqual(tls.read_sticky(p), tls.Sticky())
            tls.write_sticky(p, tls.Sticky(False, 3))
            self.assertEqual(tls.write_sticky(p, tls.Sticky(True, 1)), tls.Sticky(True, 3))
            self.assertEqual(tls.read_sticky(p), tls.Sticky(True, 3))
            self.assertEqual(sorted(__import__("json").loads(p.read_text())), ["min_generation", "primary_distrusted"])
            p.write_text("{broken")
            self.assertEqual(tls.read_sticky(p), tls.Sticky())
        self.assertEqual(tls.Sticky(False, 1).floor_arg(), "--shardx-proxy-tls-floor=0,1")
        self.assertEqual(tls.Sticky(True, 7).floor_arg(), "--shardx-proxy-tls-floor=1,7")

    def test_the_rules_over_a_verified_chain(self):
        roots = tls.Roots(der("root_a"), der("root_b"))
        chain = lambda name, root: [der(name, 0), der(name, 1), der(root)]
        self.assertEqual(tls.judge_shardx_chain(chain("a_g1", "root_a"), roots, tls.Sticky()), tls.Sticky(False, 1))
        self.assertEqual(tls.judge_shardx_chain(chain("b_g3", "root_b"), roots, tls.Sticky(False, 2)), tls.Sticky(True, 3))
        for name, root, sticky, want in (("a_g1", "root_a", tls.Sticky(False, 2), "generation 1 is older than 2"),
                                         ("a_g5", "root_a", tls.Sticky(True, 3), "primary root after the switch"),
                                         ("a_nogen", "root_a", tls.Sticky(), "without a generation")):
            with self.assertRaises(tls.ProxyTlsError) as ctx:
                tls.judge_shardx_chain(chain(name, root), roots, sticky)
            self.assertIn(want, str(ctx.exception))
        with self.assertRaises(tls.ProxyTlsError):
            tls.judge_shardx_chain([der("a_direct", 0), der("root_a")], roots, tls.Sticky())


class NoTls13Test(Base):
    @unittest.skipIf(ssl.HAS_TLSv1_3, "this SSL library has TLS 1.3")
    def test_an_ssl_library_without_tls_1_3_says_so(self):
        self.refused("a_g1", "no TLS 1.3")


PRIMARY_SHA256 = "a206b85828e2e9c0a90656c2c079c1ec74128667a91d036f6ce04b59fac629b7"
BACKUP_SHA256 = "a1aaecb15030ab1a68bf6306f5eab174b1b3aa70ea150885db7c2d5ddcd5e8e2"


class RootsTest(unittest.TestCase):
    def test_the_embedded_roots_are_the_production_primary_then_backup(self):
        import hashlib
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop(tls.ROOTS_ENV, None)
            roots = tls.load_roots()
            self.assertEqual(hashlib.sha256(roots.primary).hexdigest(), PRIMARY_SHA256)
            self.assertEqual(hashlib.sha256(roots.backup).hexdigest(), BACKUP_SHA256)
            self.assertEqual(tls.subject_cn(roots.primary), "ShardX Proxy Root A")
            self.assertEqual(tls.subject_cn(roots.backup), "ShardX Proxy Root B")
            # The engine has them too: nothing to hand over without the variable.
            self.assertIsNone(tls.roots_pem_arg())

    def test_the_variable_replaces_them_and_goes_to_the_engine_as_base64(self):
        with mock.patch.dict(os.environ, {tls.ROOTS_ENV: str(FIX / "roots.pem")}):
            roots = tls.load_roots()
            self.assertEqual((roots.primary, roots.backup), (der("root_a"), der("root_b")))
            arg = tls.roots_pem_arg()
            self.assertTrue(arg.startswith("--shardx-proxy-tls-roots-pem="))
            self.assertEqual(base64.b64decode(arg.split("=", 1)[1]), (FIX / "roots.pem").read_bytes())
        with mock.patch.dict(os.environ, {tls.ROOTS_ENV: str(FIX / "root_a.pem")}):
            self.assertEqual(tls.load_roots(), tls.Roots(der("root_a"), None))
        with mock.patch.dict(os.environ, {tls.ROOTS_ENV: str(FIX / "a_g1.pem")}):
            # leaf + intermediate: two certificates, read as roots (the stand's file is the caller's word)
            self.assertIsNotNone(tls.load_roots())
        with mock.patch.dict(os.environ, {tls.ROOTS_ENV: str(FIX / "missing.pem")}):
            with self.assertRaises(tls.ProxyTlsError):
                tls.load_roots()
            with self.assertRaises(tls.ProxyTlsError):
                tls.roots_pem_arg()

    def test_the_engine_switches_for_tls(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.dict(os.environ, {tls.ROOTS_ENV: str(FIX / "roots.pem")}):
            sticky = Path(d) / "s.json"
            tls.write_sticky(sticky, tls.Sticky(False, 2))
            args = proxy.proxy_tls_args(sticky)
            self.assertEqual(args[0], "--shardx-proxy-tls-floor=0,2")
            self.assertTrue(args[1].startswith("--shardx-proxy-tls-roots-pem="))
            os.environ.pop(tls.ROOTS_ENV)
            self.assertEqual(proxy.proxy_tls_args(sticky), ["--shardx-proxy-tls-floor=0,2"])

    def test_tls_turns_an_http_proxy_into_https_for_the_engine(self):
        p = proxy.parse_proxy("http://u%40x:p%3A@10.0.0.1:8080")
        self.assertEqual(p.to_arg(), "http://u%40x:p%3A@10.0.0.1:8080")
        self.assertEqual(p.to_arg(tls=True), "https://u%40x:p%3A@10.0.0.1:8080")
        self.assertEqual(proxy.parse_proxy("socks5://h:1").to_arg(tls=True), "socks5://h:1")


@unittest.skipIf(NEEDS_CHAIN, "needs the verified chain (Python 3.10+) and TLS 1.3")
class ShardXChainTest(Base):
    def test_a_chain_of_the_primary_root_passes_and_sets_the_floor(self):
        self.assertEqual(self.connect("a_g1"), "shardx")
        self.assertEqual(self.floor(), tls.Sticky(False, 1))

    def test_a_leaf_for_another_ip_is_refused_without_a_second_try(self):
        self.refused("a_g1_other_ip", "certificate of the proxy")
        self.assertEqual(self.floor(), tls.Sticky())

    def test_a_stranger_root_is_refused(self):
        self.refused("s_g9", "certificate of the proxy")

    def test_expired_outside_the_zones_and_without_a_generation_are_refused(self):
        self.refused("a_g1_expired", "expired")
        self.refused("a_g1_outside", "certificate of the proxy")
        self.refused("a_nogen", "without a generation")
        self.refused("a_direct", "without a generation")
        self.assertEqual(self.floor(), tls.Sticky())

    def test_generations_and_the_switch_to_the_backup_root(self):
        self.assertEqual(self.connect("a_g2"), "shardx")
        self.refused("a_g1", "generation 1 is older than 2")
        self.assertEqual(self.connect("b_g3"), "shardx")
        self.assertEqual(self.floor(), tls.Sticky(True, 3))
        self.refused("a_g5", "primary root after the switch")
        self.assertEqual(self.connect("b_g3"), "shardx")
        self.assertEqual(self.floor(), tls.Sticky(True, 3))

    def test_tls_below_1_3_is_refused(self):
        self.refused("a_g1", "TLS", max_tls12=True)

    def test_no_sni_for_an_ip_and_alpn_http_1_1(self):
        seen = {}
        ctx = server_ctx("a_g1")
        ctx.sni_callback = lambda sock, name, _ctx: seen.setdefault("sni", name)
        f = FakeBindProxy(tls=ctx)
        try:
            s, _ = tls.connect("127.0.0.1", f.port, 3.0, sticky_path=self.sticky)
            with s:
                self.assertEqual(s.version(), "TLSv1.3")
                self.assertEqual(s.selected_alpn_protocol(), "http/1.1")
        finally:
            f.close()
        self.assertIsNone(seen.get("sni"))


@unittest.skipUnless(ssl.HAS_TLSv1_3, "this SSL library has no TLS 1.3")
class PublicTest(Base):
    roots = None

    def test_on_the_embedded_roots_the_test_ca_is_not_ours_and_public_roots_refuse_it(self):
        self.refused("a_g1", "certificate of the proxy")

    def test_a_chain_to_a_public_root_passes_and_leaves_the_floor(self):
        # The stranger's root stands in for the system store.
        with mock.patch.dict(os.environ, {"SSL_CERT_FILE": str(FIX / "stranger_root.pem")}):
            self.assertEqual(self.connect("s_g9"), "public")
        self.assertFalse(self.sticky.exists())


@unittest.skipIf(NEEDS_CHAIN, "needs the verified chain (Python 3.10+) and TLS 1.3")
class PublicBesideShardXTest(Base):
    def test_a_public_chain_passes_beside_the_shardx_roots(self):
        with mock.patch.dict(os.environ, {"SSL_CERT_FILE": str(FIX / "stranger_root.pem")}):
            self.assertEqual(self.connect("s_g9"), "public")
            # Ours but for another IP: refused, the public store is not asked instead.
            self.refused("a_g1_other_ip", "certificate of the proxy")
        self.assertEqual(self.floor(), tls.Sticky())


@unittest.skipIf(NEEDS_CHAIN, "needs the verified chain (Python 3.10+) and TLS 1.3")
class ProbeTlsTest(Base):
    def probe(self, f, password="p", scheme="http", both=True):
        try:
            return proxy.probe_tls(proxy.parse_proxy(f.url(password=password, scheme=scheme)), timeout=3.0,
                                   both=both, sticky_path=self.sticky)
        finally:
            f.close()

    def test_bind_inside_tls(self):
        f = FakeBindProxy(tls=server_ctx("a_g1"), v6=False)
        r = self.probe(f)
        self.assertTrue(r.ok, r.error)
        self.assertEqual(r.trust, "shardx")
        self.assertEqual(r.udp.families, ["ipv4"])
        self.assertEqual(r.udp.public_address, PUBLIC)
        self.assertIsNotNone(r.ms)
        self.assertIn("Connect-UDP-Bind: ?1", f.heads[0])
        self.assertEqual(self.floor(), tls.Sticky(False, 1))

    def test_an_https_proxy_is_asked_for_udp_inside_tls(self):
        f = FakeBindProxy(tls=server_ctx("a_g1"))
        # The default sticky file is the SDK's data folder: kept out of a test.
        try:
            with mock.patch.object(tls, "default_sticky_path", lambda: self.sticky):
                r = proxy.probe_udp_reach(proxy.parse_proxy(f.url(scheme="https")), timeout=3.0, both=False)
        finally:
            f.close()
        self.assertEqual(r.families, ["ipv4"], r.error)
        self.assertEqual(self.floor(), tls.Sticky(False, 1))

    def test_a_wrong_login_inside_tls_is_not_usable(self):
        r = self.probe(FakeBindProxy(tls=server_ctx("a_g1")), password="x")
        self.assertFalse(r.ok)
        self.assertEqual(r.trust, "shardx")
        self.assertIn("407", r.error)

    def test_a_proxy_without_bind_still_has_tls(self):
        r = self.probe(FakeBindProxy(tls=server_ctx("a_g1"), bind=False))
        self.assertTrue(r.ok, r.error)
        self.assertEqual(r.udp.families, [])
        self.assertIn("HTTP 400", r.udp.error)

    def test_a_plain_proxy_has_no_tls(self):
        r = self.probe(FakeBindProxy())
        self.assertFalse(r.ok)
        self.assertIsNone(r.trust)
        self.assertTrue(r.error)

    def test_a_refused_certificate_sends_nothing(self):
        f = FakeBindProxy(tls=server_ctx("a_g1_other_ip"))
        r = self.probe(f)
        self.assertFalse(r.ok)
        self.assertEqual(f.heads, [], "no request, no login through a refused TLS")


@unittest.skipIf(NEEDS_CHAIN, "needs the verified chain (Python 3.10+) and TLS 1.3")
class LaunchChoiceTest(Base):
    """What the launch sends the engine: `proxy_tls` None (auto), True, False; https://."""

    def choose(self, f, proxy_tls, scheme="http"):
        try:
            return proxy.probe_proxy(proxy.parse_proxy(f.url(scheme=scheme)), proxy_tls, 3.0, self.sticky)
        finally:
            f.close()

    def test_auto_takes_tls_when_it_passes(self):
        f = FakeBindProxy(tls=server_ctx("a_g1"), plain_too=True)
        udp, use_tls, check = self.choose(f, None)
        self.assertTrue(use_tls)
        self.assertTrue(check.ok, check.error)
        self.assertEqual(udp.families, ["ipv4"], udp.error)
        self.assertEqual(f.tls_heads, 1)

    def test_auto_stays_plain_when_tls_does_not_pass(self):
        f = FakeBindProxy()
        udp, use_tls, check = self.choose(f, None)
        self.assertFalse(use_tls)
        self.assertFalse(check.ok)
        self.assertEqual(udp.families, ["ipv4"], udp.error)
        f = FakeBindProxy(tls=server_ctx("a_g1_other_ip"), plain_too=True)
        udp, use_tls, check = self.choose(f, None)
        self.assertFalse(use_tls)
        self.assertIn("certificate", check.error)
        self.assertEqual(udp.families, ["ipv4"], udp.error)

    def test_off_never_tries_tls(self):
        f = FakeBindProxy(tls=server_ctx("a_g1"), plain_too=True)
        udp, use_tls, check = self.choose(f, False)
        self.assertEqual((use_tls, check, f.tls_heads), (False, None, 0))
        self.assertEqual(udp.families, ["ipv4"])

    def test_on_and_https_are_tls_even_when_the_check_fails(self):
        udp, use_tls, check = self.choose(FakeBindProxy(), True)
        self.assertTrue(use_tls)
        self.assertFalse(check.ok)
        self.assertEqual(udp.families, [])
        self.assertTrue(udp.error)
        f = FakeBindProxy(tls=server_ctx("a_g1"))
        udp, use_tls, check = self.choose(f, False, scheme="https")
        self.assertTrue(use_tls and check.ok)
        self.assertEqual(udp.families, ["ipv4"])


@unittest.skipIf(NEEDS_CHAIN, "needs the verified chain (Python 3.10+) and TLS 1.3")
class EngineWithoutRootsTest(Base):
    """An engine without the ShardX proxy roots (158.0.8127.36) refuses https:// to our proxy."""

    def choose(self, f, proxy_tls, scheme="http"):
        try:
            return proxy.probe_proxy(proxy.parse_proxy(f.url(scheme=scheme)), proxy_tls, 3.0, self.sticky, engine_tls=False)
        finally:
            f.close()

    def test_auto_and_on_stay_plain_and_say_why(self):
        for choice in (None, True):
            f = FakeBindProxy(tls=server_ctx("a_g1"), plain_too=True)
            udp, use_tls, check = self.choose(f, choice)
            self.assertFalse(use_tls, choice)
            self.assertEqual(f.tls_heads, 0, "no TLS tried for an engine that cannot take it")
            self.assertEqual(udp.families, ["ipv4"], udp.error)
            self.assertFalse(check.ok)
            self.assertIn("does not check the ShardX proxy roots", check.error)

    def test_off_and_an_https_proxy_are_left_as_they_are(self):
        f = FakeBindProxy(tls=server_ctx("a_g1"), plain_too=True)
        udp, use_tls, check = self.choose(f, False)
        self.assertEqual((use_tls, check), (False, None))
        f = FakeBindProxy(tls=server_ctx("a_g1"))
        udp, use_tls, check = self.choose(f, None, scheme="https")
        self.assertTrue(use_tls and check.ok, check.error)


@unittest.skipUnless(os.environ.get("SHARDX_TEST_TLS_PROXY"), "needs SHARDX_TEST_TLS_PROXY=host:port:user:pass")
class LiveTest(unittest.TestCase):
    def test_bind_inside_tls_with_a_shardx_chain(self):
        host, port, user, password = os.environ["SHARDX_TEST_TLS_PROXY"].split(":", 3)
        p = proxy.ParsedProxy("http", host, int(port), user, password)
        with tempfile.TemporaryDirectory() as d:
            sticky = Path(d) / "proxy_tls_sticky.json"
            r = proxy.probe_tls(p, both=True, sticky_path=sticky)
            print(f"\nlive TLS: ok={r.ok} trust={r.trust} {r.ms and round(r.ms)} ms, UDP {r.udp.families} "
                  f"public {r.udp.public_address}, {r.error or r.udp.error}", file=sys.stderr)
            self.assertTrue(r.ok, r.error)
            self.assertEqual(r.trust, "shardx")
            self.assertTrue(r.udp.webrtc, r.udp.error)
            self.assertGreaterEqual(tls.read_sticky(sticky).min_generation, 1)
            plain = proxy.probe_udp_reach(p, both=False)
            self.assertTrue(plain.webrtc, plain.error)
            bad = proxy.probe_tls(proxy.ParsedProxy("http", host, int(port), user, password + "x"), sticky_path=sticky)
            self.assertFalse(bad.ok)
            self.assertIn("407", bad.error or "")


if __name__ == "__main__":
    unittest.main()
