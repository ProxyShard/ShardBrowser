"""ShardX Python SDK — launch isolated anti-detect browser profiles from Python.

Quickstart:

    from shardx import ShardX

    sdk = ShardX()
    # Engine + fingerprint library auto-download from CDN on first call,
    # the Widevine CDM from Google — no separate install step.

    # Launch a specific profile
    sess = sdk.launch("win-rtx4060", proxy="socks5://user:pass@host:port", cdp=True)
    print(sess.cdp_url)

    # Or pick a random profile (optionally filtered by platform)
    sess = sdk.launch(platform="Windows", randomize=True)

    sess.stop()

The SDK mirrors every pre-launch step the desktop launcher does:

  • host-aware hardware randomisation (cores bracketed against the
    real CPU, deviceMemory capped at the real RAM bucket)
  • screen strategy (cap to host on macOS, replace with host on Win/Linux)
  • resolve `"auto"` sentinels for timezone / navigator.language /
    geolocation through a live geo lookup over the bound proxy
  • UDP probe (SOCKS5 UDP_ASSOCIATE, HTTP bound UDP) → QUIC + WebRTC policy
  • TLS check of an HTTP proxy (same port, ShardX roots) → `https://` to the engine
"""
from __future__ import annotations

import json
import random
import uuid
from typing import Optional, Union

from contextlib import asynccontextmanager

from patchright.async_api import Browser as PatchrightBrowser, async_playwright

from .auto_resolve import has_auto_fields, resolve_auto_fields
from .browser import Browser, BrowserSession
from .engine_caps import checks_proxy_roots
from .geo import GeoInfo, geo_check_via
from .motion import Motion
from .host import (
    host_logical_cores,
    host_ram_bucket_gb,
    host_ram_gb,
    host_screen_size,
)
from .profile import FingerprintLibrary, Profile
from .proxy import (ParsedProxy, TlsReach, UdpReach, parse_proxy, probe_proxy, probe_tls, probe_udp,
                    probe_udp_reach)
from .randomize import (
    randomize_device_claims,
    randomize_hardware,
    randomize_platform_version,
    settle_platform_version,
)
from .runtime import RUNTIME_DIR, Runtime, apply_engine_version, remove_profile_dir
from .screen import apply_screen_strategy, default_mode_for


class ShardX:
    """Top-level facade: bundles the runtime + fingerprint library + launcher."""

    def __init__(
        self,
        cache_dir: Optional[str] = None,
        profiles_dir: Optional[str] = None,
    ) -> None:
        """
        Args:
            cache_dir: where the engine, Widevine, and bundled fingerprint
                library live (defaults to the per-OS app-data dir).
            profiles_dir: per-profile user-data-dir root (cookies, IndexedDB,
                cache). Defaults to `./shardx-profiles/` relative to the
                running script — easy for users to find. Per-launch override
                also available via `launch(..., user_data_dir=...)`.
        """
        self.runtime = Runtime(cache_dir=cache_dir, profiles_dir=profiles_dir)
        self.library = FingerprintLibrary(self.runtime)
        self._browser = Browser(self.runtime)

    def list_profiles(self, *, platform: Optional[str] = None) -> list[str]:
        """Return bundled fingerprint ids, optionally filtered by platform.
        Auto-installs the fingerprint library on first call."""
        self.runtime.install()
        if platform:
            return list(self.library.filter(platform=platform))
        return self.library.ids()

    def random_profile(self, *, platform: Optional[str] = None) -> Profile:
        """Pick a random profile from the library (optionally platform-filtered).
        Auto-installs the fingerprint library on first call."""
        ids = self.list_profiles(platform=platform)
        if not ids:
            raise RuntimeError(
                f"No bundled profiles found{' for platform=' + platform if platform else ''}."
            )
        return self.library.load(random.choice(ids))

    # ---- persistent profiles ----
    #
    # A *saved profile* is a frozen, uniquely-id'd copy of a library template
    # (or a random one) enriched with randomized hardware/platform_version —
    # the same thing the desktop launcher does on "create profile". It lives in
    # its own folder `<profiles_root>/<id>/` together with its browser state, so
    # you can reopen the exact same profile later or delete it.

    def create_profile(
        self,
        template: Optional[str] = None,
        *,
        platform: Optional[str] = None,
        refresh_rate: Optional[int] = None,
    ) -> Profile:
        """Create a new persistent profile from a library template (or a random
        one when `template` is None), enriched with randomized hardware +
        platform_version under a fresh unique id, and frozen to disk. Launch it
        with `launch(profile, randomize=False)`.

        `refresh_rate` is how often the claimed display refreshes, in Hz. No web
        API reports it; a page measures it by timing requestAnimationFrame, so
        leaving it out is not neutral — the engine then claims 60, which is what
        most machines report, instead of the host's own screen. Frames can only
        be slowed, so a rate above the host's panel runs at the panel's."""
        self.runtime.install()
        if template is None:
            config = dict(self.random_profile(platform=platform).config)
        else:
            config = dict(self.library.load(template).config)
        pid = uuid.uuid4().hex
        # Seed hardware by the new id so the pick is stable across reopens.
        randomize_hardware(config, profile_id=pid)
        randomize_platform_version(config)
        randomize_device_claims(config)
        if refresh_rate is not None:
            if not 24 <= refresh_rate <= 480:
                raise ValueError(f"refresh_rate must be 24..480, got {refresh_rate}")
            screen = dict(config.get("screen") or {})
            screen["refresh_rate"] = refresh_rate
            config["screen"] = screen
        profile = Profile(config, id=pid)
        self.save_profile(profile)
        return profile

    def save_profile(self, profile: Profile) -> None:
        """Persist a profile's current config to its on-disk folder. Call after
        mutating a reopened profile (e.g. `set_noise`) to keep changes."""
        path = self._profile_json_path(profile.id)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(profile.config, indent=2), encoding="utf-8")

    def open_profile(self, id: str) -> Profile:
        """Reopen a previously created profile by id (same fingerprint + state)."""
        path = self._profile_json_path(id)
        if not path.exists():
            raise FileNotFoundError(f"saved profile {id!r} not found")
        return Profile(json.loads(path.read_text(encoding="utf-8")), id=id)

    def list_saved_profiles(self) -> list[str]:
        """Ids of every saved profile, sorted."""
        root = self.runtime.profiles_root
        if not root.exists():
            return []
        return sorted(p.name for p in root.iterdir() if (p / "profile.json").exists())

    def delete_profile(self, id: str) -> None:
        """Delete a saved profile and all its state (cookies, cache, …). Waits a
        few seconds for a browser still closing on it; raises if it stays."""
        if not id or id in (".", "..") or "/" in id or "\\" in id:
            raise ValueError(f"invalid profile id {id!r}")
        remove_profile_dir(self.runtime.profiles_root / id)

    def _profile_json_path(self, id: str):
        return self.runtime.profiles_root / id / "profile.json"

    def launch(
        self,
        profile: Union[Profile, dict],
        *,
        randomize: bool = False,
        **kwargs,
    ) -> BrowserSession:
        """Launch a profile.

        Args:
            profile: a `Profile` (or a raw config dict). Get one from
                `create_profile()` (recommended — a persistent profile),
                `Profile.from_file()`, or build your own. Library templates
                aren't launched directly: call `create_profile(...)` first so
                each run has a stable identity and the bundled fingerprint
                library stays untouched.
            randomize: when True, freshly randomise `hardware_concurrency`,
                `device_memory` and `platform_version` before launch. Leave it
                off for a saved profile or its frozen fingerprint will drift.
            proxy, cdp, headless (True, False or "light"), lean, webrtc,
            webrtc_public_ip, quic, proxy_tls, screen_mode, extra_args, env,
            probe_timeout, hide_profile_name: passed to `Browser.launch` —
            see its docstring.
        """
        if isinstance(profile, dict):
            profile = Profile(profile)
        elif not isinstance(profile, Profile):
            raise TypeError(
                "launch() takes a Profile (or config dict). To launch a library "
                "template or a random one, call create_profile(...) first, then "
                "launch the returned profile."
            )
        self.runtime.install()
        if randomize:
            randomize_hardware(profile.config, profile_id=profile.id)
            randomize_platform_version(profile.config)
        return self._browser.launch(profile, **kwargs)

    @asynccontextmanager
    async def session(self, profile, **kwargs):
        """Async context manager: launches a profile AND attaches
        patchright, yielding a `patchright.async_api.Browser` ready to
        drive (no manual `connect_over_cdp` plumbing).

        `profile` is a `Profile` from `create_profile()` (recommended),
        `Profile.from_file()`, or your own config dict.

        Example:

            profile = sdk.create_profile("win-rtx4060")
            async with sdk.session(profile, proxy="socks5://...") as browser:
                ctx = browser.contexts[0]
                page = await ctx.new_page()
                await page.goto("https://example.com")

        The underlying `BrowserSession` is attached as `browser._shardx`
        if you need `cdp_url`, `geo`, `proxy_udp_ms`, etc.
        """
        kwargs.setdefault("cdp", True)
        bsess = self.launch(profile, **kwargs)
        if not bsess.cdp_url:
            bsess.stop()
            raise RuntimeError("CDP endpoint unavailable — engine failed to expose remote-debugging port")

        try:
            async with async_playwright() as pw:
                browser: PatchrightBrowser = await pw.chromium.connect_over_cdp(bsess.cdp_url)
                browser._shardx = bsess  # type: ignore[attr-defined]
                try:
                    yield browser
                finally:
                    try:
                        await browser.close()
                    except Exception:
                        pass
        finally:
            # Also when attaching failed: a browser left running keeps the profile.
            bsess.stop()

    def check_proxy(self, proxy_url: str, proxy_tls: Optional[bool] = None) -> dict:
        """Validate a proxy URL before binding it to a profile.

        Returns a dict with the same fields the launcher uses to decide
        QUIC / WebRTC policy and TLS to the proxy:

            {
              "udp_ms":              float | None,
              "udp_families":        ["ipv4", "ipv6"],  # what the relay carried (#179)
              "udp_error":           str | None,        # why no UDP came back
              "udp_public_address":  str | None,        # HTTP bind: the tunnel's outside ip:port
              "tls":                 bool,              # TLS on the proxy's port passed (HTTP proxies)
              "tls_trust":           "shardx" | "public" | None,
              "tls_error":           str | None,        # why TLS is not usable
              "geo":                 GeoInfo,
              "would_use_tls":       bool,              # launch with the same `proxy_tls` sends https://
              "would_enable_quic":   bool,
              "would_set_webrtc":    "auto" | "tcp_only",
            }

        SOCKS5 is asked by UDP_ASSOCIATE, an HTTP proxy by bound UDP, with and
        without TLS side by side; the udp_* fields are of the way the launch
        would go (inside TLS when would_use_tls). QUIC goes on when either family
        works; WebRTC through the relay needs IPv4, so an IPv6-only relay leaves
        it TCP-only.
        """
        parsed = parse_proxy(proxy_url)
        sticky = self.runtime.proxy_tls_sticky_path
        # TLS only for an engine that checks the ShardX proxy roots (an installed one; none counts as older).
        reach, use_tls, tls = probe_proxy(parsed, proxy_tls, 6.0, sticky, both=True,
                                          engine_tls=checks_proxy_roots(self.runtime.binary_path))
        # The geo request goes the way the launch would: over TLS to the proxy when it would.
        geo = geo_check_via(parsed.via_tls(sticky) if use_tls else parsed)
        return {
            "udp_ms": reach.ms,
            "udp_families": reach.families,
            "udp_error": reach.error,
            "udp_public_address": reach.public_address,
            "tls": bool(tls and tls.ok),
            "tls_trust": tls.trust if tls else None,
            "tls_error": tls.error if tls else None,
            "geo": geo,
            "would_use_tls": use_tls,
            "would_enable_quic": reach.quic,
            "would_set_webrtc": "auto" if reach.webrtc else "tcp_only",
        }


__all__ = [
    "ShardX",
    "Runtime", "RUNTIME_DIR", "apply_engine_version",
    "Profile", "FingerprintLibrary",
    "Browser", "BrowserSession",
    "randomize_device_claims", "randomize_hardware", "randomize_platform_version", "settle_platform_version",
    "ParsedProxy", "UdpReach", "TlsReach", "parse_proxy", "probe_udp", "probe_udp_reach", "probe_tls",
    "probe_proxy",
    "host_logical_cores", "host_ram_gb", "host_ram_bucket_gb", "host_screen_size",
    "apply_screen_strategy", "default_mode_for",
    "GeoInfo", "geo_check_via",
    "has_auto_fields", "resolve_auto_fields",
    "Motion",
    "checks_proxy_roots",
]
__version__ = "2.1.9"
