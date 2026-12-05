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


class FakeUdpProxy:
    """A SOCKS5 proxy whose relay sits at 127.0.0.1 whatever it carries; with no family it answers junk."""

    def __init__(self, v4: bool, v6: bool):
        self.v4, self.v6 = v4, v6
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

    def _relay(self):
        while True:
            try:
                d, frm = self.udp.recvfrom(2048)
            except OSError:
                return
            head, carried = (22, self.v6) if d[3] == 0x04 else (10, self.v4)
            if not carried and (self.v4 or self.v6):
                continue
            txn = d[head + 8:head + 20] if carried else b"\0" * 12
            self.udp.sendto(d[:head] + b"\x01\x01\x00\x00" + MAGIC + txn, frm)

    def close(self):
        for s in [self.tcp, self.udp, *self.held]:
            s.close()


class UdpProbeTest(unittest.TestCase):
    def reach(self, v4, v6, both=True):
        f = FakeUdpProxy(v4, v6)
        try:
            return proxy.probe_udp_reach(proxy.parse_proxy(f.url()), timeout=3.0, both=both)
        finally:
            f.close()

    def test_ipv4_only_relay_keeps_quic_and_webrtc(self):
        r = self.reach(True, False)
        self.assertEqual(r.families, ["ipv4"])
        self.assertTrue(r.quic and r.webrtc)

    def test_ipv6_only_relay_at_an_ipv4_address(self):
        r = self.reach(False, True)
        self.assertEqual(r.families, ["ipv6"])
        self.assertTrue(r.quic)
        self.assertFalse(r.webrtc, "WebRTC through the relay needs IPv4")
        self.assertEqual(self.reach(False, True, both=False).families, ["ipv6"])

    def test_relay_that_carries_neither_family_is_no_udp(self):
        r = self.reach(False, False)
        self.assertEqual(r.families, [])
        self.assertFalse(r.quic or r.webrtc)


if __name__ == "__main__":
    unittest.main()
