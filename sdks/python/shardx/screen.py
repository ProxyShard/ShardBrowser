"""Screen strategies — three modes that match what the launcher does
in `clamp_screen_to_real_display` (`src-tauri/src/lib.rs`):

* `"profile"`   — keep whatever the fingerprint claims.
* `"cap_to_host"` — macOS default. Scale `screen.*` and `window.*` down
  if the host monitor is smaller than the FP claim; no-op otherwise.
* `"use_host"`  — Win/Linux default. Overwrite `screen.*` with the host
  display, subtract a small taskbar inset for avail_height, write
  matching window outer/inner sizes.

All modes leave DPR / color_depth / orientation / etc. untouched, and in
every mode a window bigger than its screen is fitted (`fit_window_to_screen`).
"""
from __future__ import annotations

from typing import Any, Optional, Tuple

from .host import host_screen_size
from .runtime import config_claims_mobile


def apply_screen_strategy(config: dict, mode: str) -> None:
    """Mutate `config` in place per `mode`. Unknown modes are no-ops. A phone keeps
    the handset's screen in every mode, as in the launcher (#131)."""
    if config_claims_mobile(config):
        return
    # No host info — every mode degrades to no-op rather than risk a wrong write.
    host = None if mode == "profile" else host_screen_size()
    if host is not None:
        host_w, host_h = host
        if mode == "cap_to_host":
            _cap_to_host(config, host_w, host_h)
        elif mode == "use_host":
            _use_host(config, host_w, host_h)
    fit_window_to_screen(config)


def _int(v: Any) -> int:
    try:
        return int(v or 0)
    except (TypeError, ValueError):
        return 0


def fit_window_to_screen(config: dict) -> bool:
    """A window bigger than its screen's work area shrinks to fit (#215), as the launcher's
    `fit_window_to_screen`: outer within avail, inner within outer, the browser's chrome kept."""
    if config_claims_mobile(config):
        return False
    scr, win = config.get("screen"), config.get("window")
    if not isinstance(scr, dict) or not isinstance(win, dict):
        return False
    w, h = _int(scr.get("width")), _int(scr.get("height"))
    ow, oh = _int(win.get("outer_width")), _int(win.get("outer_height"))
    if w <= 0 or h <= 0 or ow <= 0 or oh <= 0:
        return False
    aw = min(a if (a := _int(scr.get("avail_width"))) > 0 else w, w)
    ah = min(a if (a := _int(scr.get("avail_height"))) > 0 else h, h)
    iw, ih = _int(win.get("inner_width")), _int(win.get("inner_height"))
    # A side that does not fit takes the size the launcher derives for it.
    fit_ow = min(ow, aw)
    fit_oh = max(ah - 1, 1) if oh > ah else oh

    def inner(i: int, outer: int, fitted: int) -> int:
        if i <= 0:
            return i
        shrunk = fitted - max(outer - i, 0) if fitted < outer else i
        return min(max(shrunk, 1), fitted)

    fit_iw, fit_ih = inner(iw, ow, fit_ow), inner(ih, oh, fit_oh)
    if (fit_ow, fit_oh, fit_iw, fit_ih) == (ow, oh, iw, ih):
        return False
    win["outer_width"], win["outer_height"] = fit_ow, fit_oh
    if iw > 0:
        win["inner_width"] = fit_iw
    if ih > 0:
        win["inner_height"] = fit_ih
    return True


def _scr(config: dict) -> dict:
    s = config.get("screen")
    if not isinstance(s, dict):
        s = {}
        config["screen"] = s
    return s


def _win(config: dict) -> dict:
    w = config.get("window")
    if not isinstance(w, dict):
        w = {}
        config["window"] = w
    return w


def _cap_to_host(config: dict, host_w: int, host_h: int) -> None:
    scr = config.get("screen")
    if not isinstance(scr, dict):
        return
    fp_w = int(scr.get("width") or 0)
    fp_h = int(scr.get("height") or 0)
    if fp_w <= 0 or fp_h <= 0:
        return
    if host_w >= fp_w and host_h >= fp_h:
        return  # host >= FP → keep curated FP screen (mac default)

    # Scale proportionally; keep aspect-ratio.
    ratio = min(host_w / fp_w, host_h / fp_h)
    new_w = max(1, int(round(fp_w * ratio)))
    new_h = max(1, int(round(fp_h * ratio)))

    fp_aw = int(scr.get("avail_width") or fp_w)
    fp_ah = int(scr.get("avail_height") or fp_h)
    new_aw = max(1, int(round(fp_aw * ratio)))
    new_ah = max(1, int(round(fp_ah * ratio)))

    scr["width"]  = new_w
    scr["height"] = new_h
    scr["avail_width"]  = new_aw
    scr["avail_height"] = new_ah

    win = config.get("window")
    if isinstance(win, dict):
        for k in ("outer_width", "inner_width"):
            v = win.get(k)
            if isinstance(v, (int, float)) and v > 0:
                win[k] = max(1, int(round(v * ratio)))
        for k in ("outer_height", "inner_height"):
            v = win.get(k)
            if isinstance(v, (int, float)) and v > 0:
                win[k] = max(1, int(round(v * ratio)))


def _use_host(config: dict, host_w: int, host_h: int) -> None:
    import sys
    taskbar_h = 40 if sys.platform == "win32" else 0
    avail_w = host_w
    avail_h = max(1, host_h - taskbar_h)

    scr = _scr(config)
    scr["width"]  = host_w
    scr["height"] = host_h
    scr["avail_width"]  = avail_w
    scr["avail_height"] = avail_h

    win = _win(config)
    win["outer_width"]  = avail_w
    win["outer_height"] = max(1, avail_h - 1)
    win["inner_width"]  = avail_w
    win["inner_height"] = max(1, avail_h - 88)


def default_mode_for(platform: str, mobile: bool = False) -> str:
    """Map `navigator.platform` to the launcher's default screen mode. A phone is
    "profile" whatever its platform says: an imported one can say plain "Linux"."""
    if mobile:
        return "profile"
    if platform == "macOS":
        return "cap_to_host"
    if platform in ("Windows", "Linux"):
        return "use_host"
    return "profile"
