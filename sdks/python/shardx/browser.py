"""Browser launch + lifecycle. Spawns the ShardX engine with the same
spoofing flags the desktop launcher uses, plus pre-launch:

  • resolve_auto_fields  — fill timezone/language/geolocation from a
    live geo lookup through the bound proxy.
  • apply_screen_strategy — cap to host monitor (macOS) or replace with
    the host monitor (Win/Linux), matching the launcher's
    `clamp_screen_to_real_display` / `--shardx-real-screen` switch.
  • probe_udp_reach      — decide QUIC + WebRTC policy from a live probe
    (SOCKS5 UDP_ASSOCIATE, HTTP bound UDP): QUIC on either family,
    WebRTC relay on IPv4 (#179).
  • probe_tls            — TLS to an HTTP proxy on the same port, its
    certificate checked by the ShardX roots; with `proxy_tls` auto the
    engine gets `https://` when it passed.
  • ensure_widevine      — the Widevine CDM from Google, put into the
    profile's user-data-dir before the engine starts.
"""
from __future__ import annotations

import base64
import json
import os
import signal
import socket
import subprocess
import sys
import time
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from typing import Optional, Union

from .auto_resolve import has_auto_fields, resolve_auto_fields
from .geo import GeoInfo, geo_check_via
from .profile import Profile, user_data_dir as _user_data_dir
from .engine_caps import checks_proxy_roots
from .proxy import ParsedProxy, UdpReach, parse_proxy, probe_proxy, proxy_tls_args
from .randomize import settle_platform_version
from .runtime import (Runtime, adopt_library_fields, apply_apple_webgpu_features, apply_chrome_brand,
                      apply_engine_version, wait_profile_released)
from .screen import apply_screen_strategy, default_mode_for
from .widevine import ensure_widevine, harvest_widevine, install_widevine

_NOISE_DEFAULT = {
    "canvas":       {"enabled": False, "seed": 0},
    "webgl":        {"enabled": False, "seed": 0, "intensity": 0},
    "audio":        {"enabled": False, "seed": 0},
    "client_rects": {"enabled": False, "seed": 0, "max_offset": 0},
    "sensors":      {"enabled": False, "seed": 0},
    "fonts":        {"enabled": False, "seed": 0},
}


def _noise_seed(profile_id: str, slot: str) -> int:
    """Deterministic non-zero 32-bit FNV-1a of `<id>::<slot>`."""
    h = 2166136261
    for b in f"{profile_id}::{slot}".encode():
        h = ((h ^ b) * 16777619) & 0xFFFFFFFF
    return h or 1


def apply_noise_seeds(config: dict, profile_id: str) -> None:
    """Add the default noise block when absent, then fill any seed-0 vector
    with a stable per-profile value — without it every profile would share
    seed 0 and produce an identical canvas/audio/WebGL fingerprint."""
    noise = config.get("noise")
    if not isinstance(noise, dict):
        noise = {k: dict(v) for k, v in _NOISE_DEFAULT.items()}
        config["noise"] = noise
    for slot, block in noise.items():
        if isinstance(block, dict) and not block.get("seed"):
            block["seed"] = _noise_seed(profile_id, slot)


def _close_over_cdp(ws_url: str, timeout: float = 2.0) -> bool:
    """Ask the browser to quit with CDP `Browser.close`, the way the launcher
    closes a profile: it writes out what pages saved and exits, where a signal
    on Windows ends it on the spot (#130). One masked text frame over a plain
    socket, so no WebSocket package is needed. True when the request went out."""
    u = urllib.parse.urlparse(ws_url)
    try:
        with socket.create_connection((u.hostname, u.port), timeout=timeout) as s:
            key = base64.b64encode(os.urandom(16)).decode()
            s.sendall(
                f"GET {u.path} HTTP/1.1\r\nHost: {u.hostname}:{u.port}\r\nUpgrade: websocket\r\n"
                f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode()
            )
            if not s.recv(1024).startswith(b"HTTP/1.1 101"):
                return False
            payload = b'{"id":1,"method":"Browser.close"}'
            mask = os.urandom(4)
            s.sendall(bytes([0x81, 0x80 | len(payload)]) + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))
            return True
    except OSError:
        return False


@dataclass
class BrowserSession:
    pid: int
    user_data_dir: Path
    cdp_url: Optional[str]
    process: subprocess.Popen = field(repr=False)
    proxy_udp_ms: Optional[float] = None
    quic_enabled: bool = False
    webrtc_mode: str = "auto"
    geo: Optional[GeoInfo] = None
    # TLS to the proxy: the engine got `https://`.
    proxy_tls: bool = False
    _stopped: bool = field(default=False, repr=False)

    def stop(self, timeout: float = 5.0) -> None:
        """Closes the browser and returns once it has let go of the profile."""
        if self._stopped:
            return
        self._stopped = True
        try:
            self._end(timeout)
        finally:
            # Chromium started elevated on Windows restarts itself without admin rights, so the
            # browser holding the profile is not always our process (as the launcher's watch_lock).
            wait_profile_released(self.user_data_dir, timeout)

    def _end(self, timeout: float) -> None:
        try:
            # A session with CDP is closed the way the launcher closes it; the
            # signals below are what is left when that is not possible.
            if self.cdp_url and _close_over_cdp(self.cdp_url):
                try:
                    self.process.wait(timeout=timeout)
                    return
                except subprocess.TimeoutExpired:
                    pass
            if sys.platform == "win32":
                self.process.terminate()
            else:
                self.process.send_signal(signal.SIGTERM)
            try:
                self.process.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=2.0)
        except ProcessLookupError:
            pass

    def __enter__(self) -> "BrowserSession":
        return self

    def __exit__(self, *exc) -> None:
        self.stop()


class Browser:
    """Resolves the engine binary + assembles the launch command line."""

    def __init__(self, runtime: Runtime):
        self.runtime = runtime

    def launch(
        self,
        profile: Profile,
        *,
        proxy: Optional[str] = None,
        cdp: bool = False,
        headless: Union[bool, str] = False,   # True | False | "light"
        lean: bool = False,                    # a window without the browser's idle pages
        extra_args: Optional[list[str]] = None,
        android_media: bool = False,
        hide_profile_name: bool = False,       # no name in the address bar / window title
        env: Optional[dict[str, str]] = None,
        webrtc: str = "auto",                  # "auto" | "block" | "tcp_only"
        webrtc_public_ip: Optional[str] = None,
        quic: Optional[bool] = None,           # None = auto-decide from UDP probe
        proxy_tls: Optional[bool] = None,      # HTTP proxy: None = TLS when the check passes and the engine can
        screen_mode: Optional[str] = None,     # "profile" | "cap_to_host" | "use_host"
        probe_timeout: float = 6.0,
        user_data_dir: Optional[str | Path] = None,
    ) -> BrowserSession:
        # Auto-install on first use (high-level ShardX.launch already does
        # this; the call is here too so low-level Browser.launch users
        # don't have to remember).
        if headless not in (True, False, "light"):
            raise ValueError(f'headless must be True, False or "light", not {headless!r}')
        self.runtime.install()

        parsed: Optional[ParsedProxy] = parse_proxy(proxy) if proxy else None

        # ---- pre-launch: UDP probe + TLS choice, auto-resolve, screen strategy ------
        # SOCKS5 relays UDP by UDP_ASSOCIATE, an HTTP proxy by bound UDP, in TLS or not.
        reach = UdpReach()
        use_tls = False
        route: Optional[ParsedProxy] = parsed
        if parsed is not None:
            sticky = self.runtime.proxy_tls_sticky_path
            # An engine without the ShardX proxy roots refuses https:// to our proxy: plain for it.
            engine_tls = checks_proxy_roots(self.runtime.binary_path)
            reach, use_tls, tls = probe_proxy(parsed, proxy_tls, probe_timeout, sticky, engine_tls=engine_tls)
            if tls is not None and tls.error and (use_tls or proxy_tls):
                print(f"[shardx] TLS to proxy {parsed.host}: {tls.error}", file=sys.stderr, flush=True)
            if reach.error and not (tls is not None and reach.error == tls.error):
                print(f"[shardx] UDP probe failed for proxy {parsed.host}: {reach.error}", file=sys.stderr, flush=True)
            # With TLS the SDK's own requests (geo, Widevine) go to the proxy over TLS too.
            if use_tls:
                route = parsed.via_tls(sticky)

        geo: Optional[GeoInfo] = None
        if has_auto_fields(profile.config):
            geo = resolve_auto_fields(profile.config, route)

        # A phone keeps its own screen whatever the option says, as in the launcher (#131).
        mode = "profile" if profile.claims_mobile else (screen_mode or default_mode_for(profile.platform))
        apply_screen_strategy(profile.config, mode)
        proxy_udp_ms: Optional[float] = reach.ms
        quic_enabled = quic if quic is not None else (parsed is not None and reach.quic)
        webrtc_mode = webrtc
        if webrtc_mode == "auto" and parsed is not None and not reach.webrtc:
            webrtc_mode = "tcp_only"

        # ---- profile + udd ---------------------------------------------
        udd_base = Path(user_data_dir).resolve() if user_data_dir else None
        udd = _user_data_dir(self.runtime, profile.id, base=udd_base)
        print(f"[shardx] profile '{profile.id}' → {udd}", flush=True)
        # Keep the spoofed Chrome version coherent with the installed engine,
        # regardless of where the profile config came from (library / file / dict).
        apply_engine_version(
            profile.config,
            self.runtime.chromium_version,
            self.runtime.grease_brand,
            self.runtime.grease_version,
            self.runtime.tls,
            self.runtime.claimed_chromium_version(profile.platform, profile.claims_mobile),
        )
        adopt_library_fields(profile.config, self.runtime.fingerprints_dir)
        apply_apple_webgpu_features(profile.config)
        settle_platform_version(profile.config)
        if profile.claims_mobile:
            apply_chrome_brand(profile.config)
        apply_noise_seeds(profile.config, profile.id)
        fp_file = udd / "fingerprint.json"
        fp_file.write_text(json.dumps(profile.config), encoding="utf-8")

        # Widevine from Google before the first start, through this profile's proxy:
        # Chrome ships with its CDM and this engine does not.
        cdm = self.runtime.widevine_cache_dir
        ensure_widevine(cdm, self.runtime.chromium_version, route)
        # Keep a newer CDM the engine fetched for itself, then hand the cached one to this profile.
        try:
            harvest_widevine(cdm, udd)
        except Exception as e:
            print(f"[shardx] Widevine harvest skipped: {e}", file=sys.stderr, flush=True)
        try:
            install_widevine(cdm, udd)
        except Exception as e:
            print(f"[shardx] Widevine not put in place: {e}", file=sys.stderr, flush=True)

        argv: list[str] = [
            str(self.runtime.binary_path),
            f"--fingerprint-profile={fp_file}",
            f"--user-data-dir={udd}",
            "--no-first-run",
        ]
        # A Linux profile keeps navigator.gpu and answers the adapter request
        # with nothing, as Chrome on Linux does; the switch removes the object.
        if not profile.has_webgpu and not profile.claims_linux_desktop:
            argv.append("--disable-features=WebGPU")
        if android_media and profile.claims_mobile:
            argv.append("--shardx-android-media")
        if hide_profile_name:
            argv.append("--shardx-hide-profile-name")
        if not headless and not cdp:
            argv += ["--restore-last-session", "--hide-crash-restore-bubble"]
        # Engine-side real-screen switch only fires on use_host (where the
        # SDK already rewrote screen.* — keep them in sync with the launcher).
        if mode == "use_host":
            argv.append("--shardx-real-screen")
        if parsed is not None:
            argv.append(f"--proxy-server={route.to_arg()}")
            if use_tls:
                # The floor of the irreversible switch, and the stand's roots when set.
                argv += proxy_tls_args(self.runtime.proxy_tls_sticky_path)
            argv.append("--enable-quic" if quic_enabled else "--disable-quic")
        if webrtc_mode == "block":
            argv += ["--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                     "--shardx-webrtc-policy=block"]
        elif webrtc_mode == "tcp_only":
            argv += ["--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                     "--shardx-webrtc-policy=tcp_only"]
            # Engine spoofs the public side of ICE candidates with this IP.
            # Match the launcher: ALWAYS resolve when proxy is bound — relying
            # on `geo` from auto-resolve only works when the profile has auto
            # sentinels, otherwise the engine falls back to the host IP.
            ip = webrtc_public_ip or (geo.ip if geo else None)
            if ip is None and route is not None:
                try:
                    ip = geo_check_via(route).ip or None
                except Exception:
                    ip = None
            if ip:
                argv.append(f"--shardx-webrtc-public-ip={ip}")
        if cdp:
            (udd / "DevToolsActivePort").unlink(missing_ok=True)
            # Gates the Motion domain, which every synthesised click and
            # keystroke goes through. Without it `Motion.createPointer` comes
            # back as "wasn't found": the domain is not merely disabled, it is
            # absent from Schema.getDomains and /json/protocol, which is what
            # keeps it free when nobody uses it. The launcher passes the same
            # flag whenever it opens a profile for automation.
            argv += [
                "--remote-debugging-port=0",
                "--remote-allow-origins=*",
                "--shardx-automation",
            ]
        # "light": headless in one process (about
        # half the memory; a page crash closes the browser). lean: a window
        # without the spare tab process, Gemini and preloaded popups.
        if headless:
            argv.append("--headless=new")
            if headless == "light":
                argv.append("--shardx-light")
        elif lean:
            argv.append("--shardx-lean")
        if extra_args:
            argv += list(extra_args)

        proc_env = os.environ.copy()
        if env:
            proc_env.update(env)
        proc = subprocess.Popen(
            argv,
            env=proc_env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=(sys.platform != "win32"),
        )

        cdp_url = _read_cdp_endpoint(udd, timeout=15.0) if cdp else None

        return BrowserSession(
            pid=proc.pid,
            user_data_dir=udd,
            cdp_url=cdp_url,
            process=proc,
            proxy_udp_ms=proxy_udp_ms,
            proxy_tls=use_tls,
            quic_enabled=quic_enabled,
            webrtc_mode=webrtc_mode,
            geo=geo,
        )


def _read_cdp_endpoint(udd: Path, timeout: float) -> Optional[str]:
    deadline = time.monotonic() + timeout
    marker = udd / "DevToolsActivePort"
    while time.monotonic() < deadline:
        if marker.exists():
            try:
                port = int(marker.read_text(encoding="utf-8").splitlines()[0].strip())
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/version", timeout=2.0) as r:
                    data = json.loads(r.read())
                    return data.get("webSocketDebuggerUrl")
            except Exception:
                pass
        time.sleep(0.1)
    return None
