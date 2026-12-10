"""#179: the UDP probe asks the relay for IPv4 and IPv6 STUN; a fake relay on loopback answers itself.

Run: python3 -m unittest discover -s sdks/python/tests (or pytest)."""
import importlib.util
import socket
import struct
import sys
import threading
import unittest
from pathlib import Path

# proxy.py is stdlib only: loaded alone, without the package's browser driver.
_spec = importlib.util.spec_from_file_location("shardx_proxy", Path(__file__).resolve().parents[1] / "shardx" / "proxy.py")
proxy = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = proxy
_spec.loader.exec_module(proxy)

MAGIC = b"\x21\x12\xa4\x42"
ATTR = b"\x00\x20\x00\x08\x00\x01\x2f\x84\xe1\x12\xa6\x43"


class FakeUdpProxy:
    """A SOCKS5 proxy whose relay sits at 127.0.0.1 whatever it carries; with no family it answers junk.
    `v4`/`v6`: seconds before that family's answer, None for silence. `odd`: a wrapper of its own (RSV,
    FRAG, a v4-mapped ATYP 4, bytes behind); `bare`: no SOCKS5 header; `v6_kills`: an IPv6 datagram
    tears the association down (#226)."""

    def __init__(self, v4=None, v6=None, odd=False, bare=False, v6_kills=False):
        self.v4, self.v6, self.odd, self.bare, self.v6_kills = v4, v6, odd, bare, v6_kills
        self.dead = False
        self.order = []
        self.tcp = socket.socket()
        self.tcp.bind(("127.0.0.1", 0))
        self.tcp.listen(1)
        self.udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.udp.bind(("127.0.0.1", 0))
        self.held = []
        for target in (self._control, self._relay):
            threading.Thread(target=target, daemon=True).start()

    def url(self) -> str:
        return f"socks5://127.0.0.1:{self.tcp.getsockname()[1]}"

    def _control(self):
        c, _ = self.tcp.accept()
        self.held.append(c)
        c.recv(4)
        c.sendall(b"\x05\x00")
        c.recv(10)
        c.sendall(b"\x05\x00\x00\x01\x7f\x00\x00\x01" + struct.pack("!H", self.udp.getsockname()[1]))

    def _send_later(self, delay, out, frm):
        def go():
            if not self.dead:
                try:
                    self.udp.sendto(out, frm)
                except OSError:
                    pass
        t = threading.Timer(delay, go)
        t.daemon = True
        t.start()

    def _relay(self):
        while True:
            try:
                d, frm = self.udp.recvfrom(2048)
            except OSError:
                return
            v6 = d[3] == 0x04
            self.order.append("v6" if v6 else "v4")
            if v6 and self.v6_kills:
                self.dead = True
            head = 22 if v6 else 10
            junk = self.v4 is None and self.v6 is None
            delay = 0 if junk else (self.v6 if v6 else self.v4)
            if delay is None:
                continue
            txn = b"\0" * 12 if junk else d[head + 8:head + 20]
            answer = b"\x01\x01\x00\x0c" + MAGIC + txn + ATTR
            if self.bare:
                out = answer
            elif self.odd:
                mapped = b"\0" * 10 + b"\xff\xff" + bytes([192, 0, 2, 1])
                out = b"\x12\x34\x01\x04" + mapped + b"\x0d\x96" + answer + b"\xee" * 5
            else:
                out = d[:head] + answer
            self._send_later(delay, out, frm)

    def close(self):
        self.dead = True
        for s in [self.tcp, self.udp, *self.held]:
            s.close()


class UdpProbeTest(unittest.TestCase):
    def reach(self, both=True, timeout=3.0, **behaviour):
        f = FakeUdpProxy(**behaviour)
        try:
            return proxy.probe_udp_reach(proxy.parse_proxy(f.url()), timeout=timeout, both=both)
        finally:
            f.close()

    def test_ipv4_only_relay_keeps_quic_and_webrtc(self):
        r = self.reach(v4=0)
        self.assertEqual(r.families, ["ipv4"])
        self.assertTrue(r.quic and r.webrtc)

    def test_ipv6_only_relay_at_an_ipv4_address(self):
        r = self.reach(v6=0)
        self.assertEqual(r.families, ["ipv6"])
        self.assertTrue(r.quic)
        self.assertFalse(r.webrtc, "WebRTC through the relay needs IPv4")
        self.assertLess(r.v6_ms, 1000, "IPv6's own round trip, not IPv4's wait")
        self.assertEqual(self.reach(both=False, v6=0).families, ["ipv6"])

    def test_relay_that_carries_neither_family_is_no_udp(self):
        r = self.reach()
        self.assertEqual(r.families, [])
        self.assertFalse(r.quic or r.webrtc)

    def test_an_answer_in_an_odd_wrapper_counts(self):
        # #226: a wrapper of the relay's own making, or none at all.
        self.assertEqual(self.reach(v4=0, v6=0, odd=True).families, ["ipv4", "ipv6"])
        self.assertTrue(self.reach(both=False, v4=0, bare=True).webrtc)

    def test_ipv6_is_asked_only_once_ipv4_is_decided(self):
        # #226: this relay drops the association over an IPv6 datagram; sent together, IPv4's answer was lost.
        self.assertEqual(self.reach(v4=0.15, v6=0, v6_kills=True).families, ["ipv4"])
        self.assertTrue(self.reach(both=False, v4=0.15, v6=0, v6_kills=True).webrtc)
        f = FakeUdpProxy(v4=0, v6=0)
        try:
            proxy.probe_udp_reach(proxy.parse_proxy(f.url()), timeout=3.0, both=False)
            self.assertEqual(f.order, ["v4"], "the launch asks nothing of IPv6 when IPv4 answered")
        finally:
            f.close()

    def test_a_slow_ipv4_answer_is_waited_for(self):
        # #226: IPv4 that takes 1-2 s, however fast IPv6 is.
        r = self.reach(both=False, timeout=6.0, v4=1.8, v6=0.05)
        self.assertTrue(r.webrtc and r.v4_ms >= 1800, r)
        self.assertEqual(self.reach(timeout=6.0, v4=1.8, v6=0.05).families, ["ipv4", "ipv6"])

    def test_the_txn_is_found_whatever_wraps_it(self):
        txn = b"\x07" * 12
        ok = b"\x00\x00\x00\x01\xc0\x00\x02\x01\x0d\x96\x01\x01\x00\x00" + MAGIC + txn
        self.assertEqual(proxy._stun_success_txns(ok), [txn])
        self.assertEqual(proxy._stun_success_txns(b"\xff\xff\x01\x09" + ok[4:]), [txn], "RSV, FRAG, ATYP of its own")
        self.assertEqual(proxy._stun_success_txns(ok[10:]), [txn], "no header at all")
        self.assertEqual(proxy._stun_success_txns(ok[:10] + b"\x00\x01" + ok[12:]), [], "our own request sent back")
        self.assertEqual(proxy._stun_success_txns(ok[:-1]), [], "cut short")


if __name__ == "__main__":
    unittest.main()
