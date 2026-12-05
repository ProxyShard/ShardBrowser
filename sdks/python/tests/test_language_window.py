"""#214: "auto" in Latin America is es-419 with Chrome's own list; #215: no window bigger than its screen.

Run: python3 -m unittest discover -s sdks/python/tests (or pytest)."""
import copy
import importlib.util
import sys
import types
import unittest
from pathlib import Path

if "httpx" not in sys.modules:
    try:
        import httpx  # noqa: F401
    except ImportError:
        sys.modules["httpx"] = types.ModuleType("httpx")

# The modules as one package, the host's monitor stood in for.
PKG = Path(__file__).resolve().parents[1] / "shardx"
pkg = types.ModuleType("shardx_lang_test")
pkg.__path__ = [str(PKG)]
sys.modules["shardx_lang_test"] = pkg
host = types.ModuleType("shardx_lang_test.host")
host.host_screen_size = lambda: (1440, 900)
sys.modules["shardx_lang_test.host"] = host


def _load(name):
    spec = importlib.util.spec_from_file_location(f"shardx_lang_test.{name}", PKG / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


languages = _load("languages")
_load("runtime")
screen = _load("screen")
auto = _load("auto_resolve")

SCREEN = {"width": 1920, "height": 1080, "avail_width": 1920, "avail_height": 1032}


class LanguageTest(unittest.TestCase):
    def test_hispanic_america_resolves_to_es_419(self):
        for cc in ("PE", "MX", "AR", "CO", "CL", "VE", "EC", "BO", "PY", "UY", "CR", "PA", "DO", "GT", "HN",
                   "SV", "NI", "PR", "CU", "pe"):
            self.assertEqual(auto._country_to_locale(cc), "es-419", cc)
        self.assertEqual(auto._country_to_locale("ES"), "es-ES")
        self.assertEqual(auto._country_to_locale("EE"), "et-EE")
        self.assertEqual(auto._country_to_locale("JO"), "ar")
        self.assertEqual(auto._country_to_locale("ZZ"), "en-US")

    def test_arabic_is_bare_ar_and_every_country_with_its_own_language_has_its_own_zone(self):
        for cc in ("SA", "AE", "EG", "JO"):
            self.assertEqual(auto._country_to_locale(cc), "ar", cc)
        letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"
        for cc in (a + b for a in letters for b in letters):
            if auto._country_to_locale(cc) != "en-US" or cc == "US":
                self.assertNotEqual(auto._country_to_timezone(cc), "UTC", cc)
        self.assertEqual(auto._country_to_timezone("PE"), "America/Lima")

    def test_the_list_and_header_are_chromes(self):
        cl = languages.chrome_languages
        self.assertEqual(cl("es-419"), ["es-419", "es"])
        self.assertEqual(cl("es-ES"), ["es-ES", "es"])
        self.assertEqual(cl("es-PE"), ["es-PE", "es-419", "es"])
        self.assertEqual(cl("en-GB"), ["en-GB", "en-US", "en"])
        self.assertEqual(cl("de-AT"), ["de-AT", "de-DE", "de", "en-US", "en"])
        self.assertEqual(languages.accept_language_header(cl("es-419")), "es-419,es;q=0.9")
        self.assertEqual(languages.accept_language_header(cl("de-DE")), "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7")


class WindowTest(unittest.TestCase):
    def test_a_window_bigger_than_its_screen_is_fitted_in_the_profile_mode_too(self):
        cfg = {"screen": dict(SCREEN), "window": {"outer_width": 2560, "outer_height": 1391, "inner_width": 2560,
                                                   "inner_height": 1304, "keep_focus": True}}
        screen.apply_screen_strategy(cfg, "profile")
        self.assertEqual(cfg["window"], {"outer_width": 1920, "outer_height": 1031, "inner_width": 1920,
                                         "inner_height": 944, "keep_focus": True})
        self.assertFalse(screen.fit_window_to_screen(cfg), "a fitted window stays")

    def test_a_window_that_fits_and_a_phone_are_left_alone(self):
        fits = {"screen": dict(SCREEN), "window": {"outer_width": 1280, "outer_height": 800, "inner_width": 1280,
                                                    "inner_height": 713}}
        before = copy.deepcopy(fits)
        self.assertFalse(screen.fit_window_to_screen(fits))
        self.assertEqual(fits, before)
        phone = {"client_hints": {"mobile": True}, "screen": {"width": 412, "height": 892},
                 "window": {"outer_width": 980, "outer_height": 1800}}
        self.assertFalse(screen.fit_window_to_screen(phone))
        self.assertEqual(phone["window"]["outer_width"], 980)


if __name__ == "__main__":
    unittest.main()
