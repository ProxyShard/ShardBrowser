"""#217: a new desktop profile gets its own audio rate, uvpa and rtt; a phone keeps its template's.

Run: python3 -m unittest discover -s sdks/python/tests (or pytest)."""
import importlib
import sys
import types
import unittest
from pathlib import Path

# The modules as one package, the host stood in for.
PKG = Path(__file__).resolve().parents[1] / "shardx"
pkg = types.ModuleType("shardx_claims_test")
pkg.__path__ = [str(PKG)]
sys.modules["shardx_claims_test"] = pkg
host = types.ModuleType("shardx_claims_test.host")
host.host_logical_cores = lambda: 8
host.host_ram_bucket_gb = lambda: 16
sys.modules["shardx_claims_test.host"] = host
randomize = importlib.import_module("shardx_claims_test.randomize")


def desktop(platform, renderer):
    return {
        "navigator": {"platform": platform, "user_agent": "Mozilla/5.0"},
        "webgl": {"unmasked_renderer": renderer},
        "audio": {"sample_rate": 44100},
        "webauthn": {"uvpa": True},
        "connection": {"effective_type": "4g", "rtt_msec": 75, "downlink_mbps": 10.0},
    }


class DeviceClaims(unittest.TestCase):
    def test_a_desktop_profile_varies_by_its_os(self):
        rates, uvpas = set(), set()
        for _ in range(400):
            cfg = desktop("Windows", "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060)")
            randomize.randomize_device_claims(cfg)
            self.assertIn(cfg["audio"]["sample_rate"], (44100, 48000))
            self.assertIn(cfg["connection"]["rtt_msec"], (50, 100, 150))
            self.assertEqual(cfg["connection"]["downlink_mbps"], 10.0)
            rates.add(cfg["audio"]["sample_rate"])
            uvpas.add(cfg["webauthn"]["uvpa"])
        self.assertEqual((len(rates), len(uvpas)), (2, 2))
        for _ in range(50):
            cfg = desktop("Linux", "ANGLE (Intel, Mesa Intel(R) UHD Graphics 630)")
            randomize.randomize_device_claims(cfg)
            self.assertIs(cfg["webauthn"]["uvpa"], False)

    def test_a_phone_keeps_its_template(self):
        cfg = {
            "navigator": {"platform": "Android", "user_agent": "Mozilla/5.0 (Linux; Android 14; K) Mobile"},
            "client_hints": {"mobile": True},
            "audio": {"sample_rate": 48000},
            "connection": {"type": "cellular4g", "rtt_msec": 250},
        }
        before = {k: dict(v) for k, v in cfg.items()}
        randomize.randomize_device_claims(cfg)
        self.assertEqual(cfg, before)


if __name__ == "__main__":
    unittest.main()
