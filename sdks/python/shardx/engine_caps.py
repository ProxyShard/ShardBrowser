"""What an engine binary can do, read from the binary itself (as the launcher's runtime/caps.rs):
a folder copied in by hand or an older engine carries no manifest entry, but its code is there.
Stdlib only."""
from __future__ import annotations

import threading
from pathlib import Path
from typing import Union

# The engine's --shardx-proxy-tls-floor: an engine with it checks a proxy's certificate against
# the ShardX proxy roots; an older one (158.0.8127.36 and before) checks it against the system
# roots and refuses ours (ERR_PROXY_CERTIFICATE_INVALID). Never change it.
PROXY_TLS_MARKER = b"shardx-proxy-tls-floor"

_SEEN: dict[tuple[str, bytes], tuple[list, bool]] = {}
_LOCK = threading.Lock()


def checks_proxy_roots(binary: Union[str, Path]) -> bool:
    """Whether an http:// proxy may go to the engine at `binary` as https://. Unknown (no
    engine, unreadable) counts as an older engine."""
    return has_marker(binary, PROXY_TLS_MARKER)


def has_marker(binary: Union[str, Path], marker: bytes) -> bool:
    """`marker` in every file the engine may run its code from. One read per engine version:
    the answer is kept against the size and mtime of every file that was read."""
    files = code_files(Path(binary))
    stamp = []
    for f in files:
        try:
            st = f.stat()
            stamp.append((str(f), st.st_size, st.st_mtime_ns))
        except OSError:
            pass
    key = (str(binary), marker)
    # Held through the read, so launches started together read the engine once.
    with _LOCK:
        seen = _SEEN.get(key)
        if seen is not None and seen[0] == stamp:
            return seen[1]
        # Every copy the stub might load must have it: a stale one without it may be the one in use.
        found = bool(files) and all(_file_contains(f, marker) for f in files)
        _SEEN[key] = (stamp, found)
        return found


def _subdirs(d: Path) -> list[Path]:
    """Real subfolders only: a symlink such as the framework's Versions/Current is not followed."""
    try:
        return sorted(e for e in d.iterdir() if e.is_dir() and not e.is_symlink())
    except OSError:
        return []


def code_files(binary: Path) -> list[Path]:
    """Every file the engine may run its code from: each version of the macOS framework named
    after the stub, each Windows chrome.dll beside chrome.exe or in a version folder, else the
    binary itself."""
    d = binary.parent
    if d.name == "MacOS":
        name = f"{binary.name} Framework"
        fw = d.parent / "Frameworks" / f"{name}.framework"
        out = [v / name for v in _subdirs(fw / "Versions")] or [fw / name]
        out = [p for p in out if p.is_file()]
        if out:
            return out
    out = [p for p in [d / "chrome.dll", *(s / "chrome.dll" for s in _subdirs(d))] if p.is_file()]
    if not out and binary.is_file():
        out.append(binary)
    return out


def _file_contains(path: Path, needle: bytes, chunk: int = 8 << 20) -> bool:
    """Streams the file, so a 300 MB engine never sits in memory at once."""
    if not needle:
        return True
    keep = len(needle) - 1
    tail = b""
    try:
        with open(path, "rb") as f:
            while True:
                block = f.read(max(chunk, len(needle)))
                if not block:
                    return False
                buf = tail + block
                if needle in buf:
                    return True
                # The tail that could still start a match carries over to the next read.
                tail = buf[-keep:] if keep else b""
    except OSError:
        return False

