"""What the engine binary can do, read from the binary (as the launcher's runtime/caps.rs): an
engine with `shardx-proxy-tls-floor` checks the ShardX proxy roots, an older one does not. Fake
engines of every layout in a scratch folder."""
import importlib.util
import os
import sys
import tempfile
import time
import unittest
from pathlib import Path

_spec = importlib.util.spec_from_file_location("shardx_engine_caps", Path(__file__).resolve().parents[1] / "shardx" / "engine_caps.py")
caps = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = caps
_spec.loader.exec_module(caps)


def code(marker: bool) -> bytes:
    return b"\x5a" * 4096 + (caps.PROXY_TLS_MARKER if marker else b"shardx-engine:load-extension-past-gates") + b"\0" * 512


def write(p: Path, data: bytes) -> Path:
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(data)
    return p


class EngineCapsTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.d = Path(self.tmp.name)

    def tearDown(self):
        self.tmp.cleanup()

    def test_a_single_binary_engine_is_read_whole(self):
        self.assertTrue(caps.checks_proxy_roots(write(self.d / "new/chrome", code(True))))
        self.assertFalse(caps.checks_proxy_roots(write(self.d / "old/chrome", code(False))))
        self.assertFalse(caps.checks_proxy_roots(self.d / "none/chrome"), "no engine counts as an older one")

    def test_a_mac_engine_is_read_in_its_framework_not_its_stub(self):
        app = self.d / "ShardX.app/Contents"
        stub = write(app / "MacOS/ShardX", code(True))  # the stub itself proves nothing
        fw = app / "Frameworks/ShardX Framework.framework"
        write(fw / "Versions/158.0.8127.36/ShardX Framework", code(False))
        write(app / "Frameworks/Other.framework/Versions/A/Other", code(True))
        self.assertFalse(caps.checks_proxy_roots(stub))
        # A new framework over the old one (size and mtime change): read again.
        time.sleep(0.01)
        write(fw / "Versions/158.0.8127.36/ShardX Framework", code(True) + b"tail")
        self.assertTrue(caps.checks_proxy_roots(stub))
        # A second version without it may be the one in use.
        write(fw / "Versions/157.0.1/ShardX Framework", code(False))
        self.assertFalse(caps.checks_proxy_roots(stub))
        # Versions/Current, a symlink, is not followed.
        os.symlink("158.0.8127.36", fw / "Versions/Current")
        (fw / "Versions/157.0.1/ShardX Framework").unlink()
        (fw / "Versions/157.0.1").rmdir()
        self.assertTrue(caps.checks_proxy_roots(stub))

    def test_a_windows_engine_is_read_in_chrome_dll_beside_or_in_its_version_folder(self):
        exe = write(self.d / "flat/chrome.exe", code(False))
        write(self.d / "flat/chrome.dll", code(True))
        self.assertTrue(caps.checks_proxy_roots(exe))
        exe = write(self.d / "versioned/chrome.exe", code(True))
        write(self.d / "versioned/158.0.8127.36/chrome.dll", code(False))
        self.assertFalse(caps.checks_proxy_roots(exe))

    def test_the_marker_across_a_read_boundary_is_found(self):
        m = caps.PROXY_TLS_MARKER
        for cut in range(1, len(m)):
            data = b"x" * (64 - cut) + m + b"y" * 10
            p = write(self.d / f"b{cut}", data)
            self.assertTrue(caps._file_contains(p, m, chunk=64), cut)
        self.assertFalse(caps._file_contains(write(self.d / "no", b"x" * 300), m, chunk=64))


if __name__ == "__main__":
    unittest.main()
