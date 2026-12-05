"""#176: delete_profile after a session removes the profile, or raises; never a silent no-op.

Run: python3 -m unittest discover -s sdks/python/tests (or pytest)."""
import errno
import importlib.util
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from pathlib import Path

# The package without its browser driver: patchright (and httpx, when absent) stood in for.
for name, attrs in (("patchright", {}), ("patchright.async_api", {"Browser": object, "async_playwright": object})):
    if name not in sys.modules:
        try:
            importlib.import_module(name)
        except ImportError:
            m = types.ModuleType(name)
            m.__dict__.update(attrs)
            sys.modules[name] = m
if "httpx" not in sys.modules:
    try:
        import httpx  # noqa: F401
    except ImportError:
        sys.modules["httpx"] = types.ModuleType("httpx")
PKG = Path(__file__).resolve().parents[1] / "shardx"
_spec = importlib.util.spec_from_file_location("shardx_delete_test", PKG / "__init__.py",
                                               submodule_search_locations=[str(PKG)])
shardx = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = shardx
_spec.loader.exec_module(shardx)
rt = sys.modules["shardx_delete_test.runtime"]
browser = sys.modules["shardx_delete_test.browser"]

POSIX = sys.platform != "win32"


def held_for(times: int, err=errno.EBUSY):
    """rmtree that finds the folder held `times` times, then removes it."""
    calls = []

    def rmtree(d):
        calls.append(d)
        if len(calls) <= times:
            raise OSError(err, os.strerror(err), str(d))
        shutil.rmtree(d)
    return rmtree, calls


class Case(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="shardx-delete-"))
        self.procs = []

    def tearDown(self):
        for p in self.procs:
            if p.poll() is None:
                p.kill()
            p.wait()
        for d, _, _ in os.walk(self.tmp):
            os.chmod(d, 0o755)
        shutil.rmtree(self.tmp, ignore_errors=True)

    def profile(self, root: Path, pid: str = "a" * 32) -> Path:
        d = root / pid
        (d / "Default" / "Network").mkdir(parents=True)
        (d / "profile.json").write_text("{}", encoding="utf-8")
        (d / "Default" / "Network" / "Cookies").write_bytes(b"x")
        return d

    def sleeper(self, secs: float) -> subprocess.Popen:
        p = subprocess.Popen([sys.executable, "-c", f"import time; time.sleep({secs})"])
        self.procs.append(p)
        # Reaped as it ends, as a browser that is not our child would be: no zombie keeps its pid.
        threading.Thread(target=p.wait, daemon=True).start()
        return p

    def lock(self, d: Path, pid: int, host: str = None) -> None:
        os.symlink(f"{host or socket.gethostname()}-{pid}", d / "SingletonLock")


class RemoveTest(Case):
    def test_files_held_for_a_moment_are_waited_for_then_the_profile_goes(self):
        d = self.profile(self.tmp)
        rmtree, calls = held_for(3)
        rt.remove_profile_dir(d, wait=5.0, rmtree=rmtree)
        self.assertFalse(d.exists())
        self.assertEqual(len(calls), 4)

    def test_a_folder_that_stays_held_raises_instead_of_passing_for_deleted(self):
        d = self.profile(self.tmp)
        rmtree, _ = held_for(10 ** 6)
        with self.assertRaises(RuntimeError) as cm:
            rt.remove_profile_dir(d, wait=0.3, rmtree=rmtree)
        self.assertIn(str(d), str(cm.exception))
        self.assertTrue((d / "profile.json").exists())

    def test_a_failure_that_is_not_a_hold_raises_at_once(self):
        d = self.profile(self.tmp)
        rmtree, calls = held_for(10 ** 6, errno.EIO)
        t = time.monotonic()
        with self.assertRaises(RuntimeError):
            rt.remove_profile_dir(d, wait=5.0, rmtree=rmtree)
        self.assertLess(time.monotonic() - t, 1.0)
        self.assertEqual(len(calls), 1)

    def test_a_missing_folder_is_already_gone(self):
        rt.remove_profile_dir(self.tmp / "nothing", wait=0.1)

    @unittest.skipUnless(POSIX and os.geteuid() != 0, "needs a folder the user cannot write")
    def test_a_real_file_that_will_not_go_raises(self):
        # What 2.1.7 did with this: rmtree(ignore_errors=True) and nothing said.
        d = self.profile(self.tmp)
        os.chmod(d / "Default" / "Network", 0o500)
        with self.assertRaises(RuntimeError):
            rt.remove_profile_dir(d, wait=0.3)
        self.assertTrue(d.exists())


@unittest.skipUnless(POSIX, "Windows reads its lock from lockfile")
class LockTest(Case):
    def test_a_live_lock_on_this_computer_holds_the_profile(self):
        d = self.profile(self.tmp)
        self.assertFalse(rt.profile_in_use(d))
        p = self.sleeper(30)
        self.lock(d, p.pid)
        self.assertTrue(rt.profile_in_use(d))
        p.kill(); p.wait()
        self.assertFalse(rt.profile_in_use(d))

    def test_a_lock_written_on_another_computer_is_not_read(self):
        d = self.profile(self.tmp)
        self.lock(d, os.getpid(), host="not-" + socket.gethostname())
        self.assertFalse(rt.profile_in_use(d))

    def test_a_browser_still_closing_is_waited_for(self):
        d = self.profile(self.tmp)
        self.lock(d, self.sleeper(0.6).pid)
        t = time.monotonic()
        rt.remove_profile_dir(d, wait=5.0)
        self.assertFalse(d.exists())
        self.assertGreater(time.monotonic() - t, 0.3)

    def test_a_running_browser_is_not_deleted_under(self):
        d = self.profile(self.tmp)
        self.lock(d, self.sleeper(30).pid)
        with self.assertRaises(RuntimeError) as cm:
            rt.remove_profile_dir(d, wait=0.3)
        self.assertIn("running browser", str(cm.exception))
        self.assertTrue((d / "profile.json").exists())
        self.assertTrue((d / "Default" / "Network" / "Cookies").exists())

    def test_stop_returns_once_the_browser_holding_the_profile_is_gone(self):
        # Our process exits at once; the browser it handed over to (Windows run
        # elevated) holds the profile a moment longer.
        d = self.profile(self.tmp)
        ours = self.sleeper(30)
        self.lock(d, self.sleeper(0.8).pid)
        sess = browser.BrowserSession(pid=ours.pid, user_data_dir=d, cdp_url=None, process=ours)
        t = time.monotonic()
        sess.stop(timeout=5.0)
        self.assertIsNotNone(ours.poll())
        self.assertFalse(rt.profile_in_use(d))
        self.assertGreater(time.monotonic() - t, 0.4)


@unittest.skipIf(POSIX, "Windows only")
class WindowsLockTest(Case):
    def test_lockfile_held_without_sharing_holds_the_profile(self):
        import ctypes
        from ctypes import wintypes
        d = self.profile(self.tmp)
        k = ctypes.WinDLL("kernel32", use_last_error=True)
        k.CreateFileW.restype = wintypes.HANDLE
        k.CreateFileW.argtypes = (wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                                  wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE)
        # As Chromium's ProcessSingleton: write access, shared for reading, gone on close.
        h = k.CreateFileW(str(d / "lockfile"), 0x40000000, 1, None, 2, 0x04000000, None)
        try:
            self.assertTrue(rt.profile_in_use(d))
            with self.assertRaises(RuntimeError):
                rt.remove_profile_dir(d, wait=0.3)
        finally:
            k.CloseHandle(wintypes.HANDLE(h))
        self.assertFalse(rt.profile_in_use(d))
        rt.remove_profile_dir(d, wait=5.0)
        self.assertFalse(d.exists())


class DeleteProfileTest(Case):
    def sdk(self):
        return shardx.ShardX(cache_dir=str(self.tmp / "cache"), profiles_dir=str(self.tmp / "profiles"))

    def test_a_saved_profile_and_its_browser_data_go(self):
        sdk = self.sdk()
        d = self.profile(sdk.runtime.profiles_root)
        self.assertEqual(sdk.list_saved_profiles(), [d.name])
        sdk.delete_profile(d.name)
        self.assertFalse(d.exists())
        self.assertEqual(sdk.list_saved_profiles(), [])

    def test_an_unknown_id_is_nothing_to_do(self):
        self.sdk().delete_profile("b" * 32)

    def test_an_id_that_is_not_a_folder_name_is_refused(self):
        sdk = self.sdk()
        d = self.profile(sdk.runtime.profiles_root)
        for bad in ("", ".", "..", "../x", "a/b", "a\\b"):
            with self.assertRaises(ValueError):
                sdk.delete_profile(bad)
        self.assertTrue(d.exists())

    @unittest.skipUnless(POSIX and os.geteuid() != 0, "needs a folder the user cannot write")
    def test_a_profile_that_cannot_be_deleted_raises(self):
        sdk = self.sdk()
        d = self.profile(sdk.runtime.profiles_root)
        os.chmod(d / "Default" / "Network", 0o500)
        with self.assertRaises(RuntimeError):
            sdk.delete_profile(d.name)


if __name__ == "__main__":
    unittest.main()
