# `shardx` — Rust SDK

Self-contained Rust SDK for the **ShardBrowser anti-detect browser**.

ShardBrowser is a free, open-source project. It works with any HTTP/SOCKS5 proxy. Disclosure: the maintainers also work as contractors for ShardX, a proxy provider. ShardX does not own or fund this project.

Same surface as the [Python](../python) and [Node](../node) SDKs: on
first use it downloads the engine and the bundled fingerprint library from
our CDN into a per-user cache dir, then launches isolated profiles
with the exact spoofing flags the desktop launcher uses. The Widevine CDM comes
from Google's component update server, as Chrome gets it, and is put into each
profile before it starts.

Supported hosts: **macOS arm64**, **Windows x64**, **Linux x64**.
On macOS/Linux the system `unzip` is used for extraction (preserves symlinks
and exec bits) — install it with `brew install unzip` / `apt install unzip`.

## Install

```toml
[dependencies]
shardx = "0.1"
tokio = { version = "1", features = ["full"] }
```

## Quickstart — launch **and drive** the browser

`session()` launches the engine and attaches a [chromiumoxide](https://docs.rs/chromiumoxide)
CDP browser in one call (the Rust equivalent of patchright in the Python/Node
SDKs). It's behind the default `control` feature.

```rust
use shardx::{ShardX, ShardXOptions, LaunchOptions};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let sdk = ShardX::new(ShardXOptions::default())?;

    // Create a persistent profile from a library template (or None for a
    // random one): enriches a COPY with randomized hw/platform_version and
    // freezes it under a unique id — the fingerprint library is read-only and
    // never launched directly. Do this once per profile.
    let profile = sdk.create_profile(Some("win-rtx4060")).await?;

    // Launch it through a proxy and get a driven browser. randomize: false
    // keeps the frozen fingerprint stable; cookies/cache persist across runs.
    let session = sdk
        .session(
            profile.clone(),
            LaunchOptions {
                proxy: Some("socks5://user:pass@host:1080".into()),
                randomize: false,
                ..Default::default()
            },
        )
        .await?;

    println!(
        "pid={}  quic={}  webrtc={:?}",
        session.engine.pid, session.engine.quic_enabled, session.engine.webrtc_mode,
    );

    // Drive it with chromiumoxide.
    let page = session.new_page("https://example.com").await?;
    println!("title: {:?}", page.get_title().await?);
    // `session.browser` is the full `chromiumoxide::Browser` for anything else.

    session.close().await?; // disconnect + stop the engine
    Ok(())
}
```

Pass `None` to `create_profile` for a **random** template. To launch your own
fingerprint, build a `Profile` (`Profile::from_file(path)` or
`Profile::new(serde_json::json!({ ... }), None)`) and hand it to `session` —
`launch`/`session` only take a `Profile`, never a raw library id.

### Without a driver (lighter build)

If you don't want the CDP client, disable the feature
(`shardx = { version = "0.1", default-features = false }`) and use
`launch` (no CDP) or `launch_cdp` (exposes `session.cdp_url` for your own
client):

```rust
let profile = sdk.create_profile(None).await?;
let mut engine = sdk.launch_cdp(profile, LaunchOptions::default()).await?;
println!("CDP: {:?}", engine.cdp_url);
engine.stop().await?;
```

## Headless and light mode

```rust
LaunchOptions { headless: true, ..Default::default() }               // no window
LaunchOptions { headless: true, light: true, ..Default::default() }  // one process
LaunchOptions { lean: true, ..Default::default() }                   // lighter window
```

Headless starts without what only a window needs (the spare tab process,
the Gemini extension, preloaded address bar popups) and runs four processes
instead of nine: on a Mac a typical page takes about 280 MB instead of 450.
Light mode puts the whole browser in one process, about 190 MB on the same
page, but a crash of any page closes the browser; on Linux it uses as much
memory as plain headless. `lean: true` gives a window the same diet. Pages see the
same profile in every mode.

## Persistent profiles

`list_profiles()` / random launches hand back **library templates** — launch
one and it re-reads the same template every time. For a profile you can
**return to** (same fingerprint *and* cookies/cache) or **delete**, create a
*saved profile*: it freezes a template (or a random one) with randomized
hardware/platform_version under a fresh unique id in its own folder
`<cache>/profiles/<id>/`, exactly like the desktop launcher's "create profile".

```rust
use shardx::{ShardX, ShardXOptions, LaunchOptions};

let sdk = ShardX::new(ShardXOptions::default())?;

// Create once (random template, or Some("win-rtx4060")).
let mut profile = sdk.create_profile(None).await?;
println!("{}", profile.id);
println!("{:?}", sdk.list_saved_profiles()?);          // ["<id>", ...]

// Launch it — randomize: false keeps the frozen fingerprint stable; cookies /
// cache persist in the profile's folder across runs.
let session = sdk.session(
    profile.clone(),
    LaunchOptions { randomize: false, ..Default::default() },
).await?;
// ... drive it, then session.close().await?; ...

// Later — even another process — reopen by id: same fingerprint + state.
let profile = sdk.open_profile(&profile.id)?;

// Remove the profile and all its state when you're done. A browser still closing
// on it is waited for a few seconds; a profile that cannot be removed is an error.
sdk.delete_profile(&profile.id)?;
```

Saved profiles never touch the bundled S3 library: templates stay read-only in
`<cache>/fingerprints/*.json`, saved profiles live in `<cache>/profiles/<id>/`
(holding `profile.json` + the browser's user-data-dir).

## Human input and finger gestures

`Motion` is the engine's own input domain: pointer trajectories that obey
Fitts's law, key-by-key typing with log-normal gaps, and the gestures a cursor
cannot make. It runs inside the browser process — nothing is injected into the
page — and it does not appear in `/json/protocol`, so a page cannot discover it.
Needs the default `control` feature.

```rust
use shardx::motion::Motion;

let session = sdk.session(profile, Default::default()).await?;
let page = session.new_page("about:blank").await?;
let motion = Motion::new(&page);

// desktop profile
motion.create_pointer(20.0, 20.0).await?;
motion.glide_to(640.0, 360.0, Some(220.0)).await?;   // the field's real width
motion.tap("left", 1).await?;
motion.enter_text("hello there", false).await?;
motion.destroy_pointer().await?;

// phone profile
motion.touch_swipe((200.0, 600.0), (200.0, 200.0), Some(true)).await?;
motion.touch_long_press(200.0, 300.0, None).await?;
motion.pinch(200.0, 400.0, 2.0, None).await?;
let o = motion.set_orientation(90, None).await?;
// o → { "angle": 90, "type": "landscape-primary", "screenWidth": 844, ... }
```

A profile that claims a touchscreen has no cursor, and the core enforces it
both ways: the pointer commands are refused on such a profile, and the finger
commands are refused on every other. There is no `touchScroll` and no fling
command — gestures are built in the browser out of the touch stream, so a real
swipe produces the scroll and the fling with the velocity the browser's own
tracker fitted. `touch_drag` differs from `touch_swipe` in the wait before the
travel: that wait is when a page's drag-and-drop starts, and a stroke that
begins earlier is a scroll.

`set_orientation` is physical and takes time — the sensors move first and the
picture commits at the end, the order a handset produces. It returns once the
new angle has reached the page, so `screen.width` read straight after is
already the turned one.

## Anti-fingerprint noise

Per-vector noise (canvas / WebGL / audio / DOMRect / sensors / fonts) is **off
by default**. `set_noise(...)` is **declarative** — exactly the vectors you list
are enabled (with soft defaults), every other one is turned off:

```rust
profile.set_noise(&["canvas", "audio", "webgl"]); // only these three on
profile.set_noise(&["canvas"]);                    // audio + webgl now off again
profile.set_noise(&[]);                            // all off
sdk.save_profile(&profile)?;                        // persist the choice
```

Leave `client_rects` (DOMRect) off: noised DOM sizes are values no real
Chrome reports, and sites detect them.

Seeds are derived **per-profile** at launch — stable across runs, unique per
profile — so two profiles with the same vectors enabled still produce different
canvas/audio/WebGL fingerprints. Soft defaults: WebGL `intensity 0.0005`,
DOMRect `max_offset 1`.

## Validate a proxy before binding it

```rust
let res = sdk.check_proxy("socks5://user:pass@host:1080").await?;
println!(
    "udp={:?}ms  quic={}  webrtc={:?}  tls={} ({:?})  exit={} ({})",
    res.udp_ms, res.would_enable_quic, res.would_set_webrtc,
    res.tls, res.tls_trust, res.geo.ip, res.geo.country_code,
);
```

The same UDP probe the launcher runs decides whether QUIC is enabled and
whether WebRTC is forced to `tcp_only`: SOCKS5 by `UDP_ASSOCIATE`, an `http://`
proxy by bound UDP (`Connect-UDP-Bind`, draft-ietf-masque-connect-udp-listen):
one tunnel, a context per STUN server. Plain CONNECT-UDP (one target per
request) is gone: a proxy that answers it with 400, or 101 without
`Connect-UDP-Bind`, has no UDP. It asks an IPv4 and an IPv6 STUN server
(`res.udp_families`): QUIC takes either family, WebRTC uses the relay only
with IPv4. `res.udp_error` says why no UDP came back (a 407 means the proxy
did not accept the login for UDP); `res.udp_public_address` is the tunnel's
outside address (`Proxy-Public-Address`).

For an HTTP proxy it also checks TLS on the same port: `res.tls`,
`res.tls_trust` (`TlsTrust::ShardX` / `TlsTrust::Public`), `res.tls_error`,
and `res.would_use_tls` (a launch would send `https://`). The `udp_*` fields
are of the way that launch would go: inside TLS when `would_use_tls`.
`check_proxy_tls(url, proxy_tls)` takes the same TLS choice as a launch.

## TLS to an HTTP proxy

A ShardX proxy answers TLS on the same port as plain HTTP. With TLS the
engine gets `https://user:pass@host:port`, and CONNECT and UDP both go inside
TLS, so nobody between you and the proxy sees the traffic or the login.
With TLS the SDK's own requests before the launch (the geo lookup, the
Widevine download) go to the proxy over TLS too, with the same check of its
certificate (`proxy_tls::reqwest_tls`). reqwest takes one TLS config for the
proxy and the sites behind it, so its verifier tells them apart by name: the
proxy's host gets the ShardX check and the sticky floor (written once the
proxy proved its key), every other name (the geo service, Google) the
ordinary check against webpki-roots.

```rust
let opts = LaunchOptions {
    proxy: Some("http://user:pass@1.2.3.4:8080".into()),
    proxy_tls: None,          // TLS if the check passes; Some(true) always, Some(false) never
    ..Default::default()
};
```

TLS needs an engine that checks the ShardX roots: the SDK looks for the
`shardx-proxy-tls-floor` mark in the engine's code (the framework on macOS,
`chrome.dll` on Windows, the binary on Linux;
`engine_caps::checks_proxy_roots`). An older engine (158.0.8127.36) checks the
proxy against the system roots and refuses it, so an `http://` proxy goes to
it without TLS whatever `proxy_tls` says (`Some(true)` prints a warning); an
`https://` proxy is left as given. `check_proxy` counts the installed engine
the same way (none installed counts as older) in `would_use_tls`, and
`tls_error` says why.

`proxy_tls: None` (the default) checks plain and TLS side by side and takes
TLS when it passed. `Some(true)` sends `https://` even when the check failed
(the engine checks the certificate itself and refuses a bad one; a warning is
printed); an `https://` proxy is always TLS. `session.proxy_tls` says what the
launch did. `probe_tls(&parsed, 6000, true, None)` runs the check alone,
`probe_proxy` makes the launch's choice.

The check (`shardx::proxy_tls`, rustls + webpki): TLS 1.3, no SNI for an IP,
ALPN `http/1.1`, `TCP_NODELAY`. The chain must lead to one of the two ShardX
roots (primary, backup), the leaf must name the IP or host you connected to,
be in date and for `serverAuth`; system roots take no part. On top, the
irreversible switch of `ps_proxy_tls::client::verify`: a chain from the backup
root makes the primary distrusted for good, and an intermediate
`ShardX Proxy Intermediate G<N>` makes every generation below `N` refused.
Both live in `proxy_tls_sticky.json` in the cache folder, only ever go up,
and reach the engine as `--shardx-proxy-tls-floor=<0|1>,<N>`. A chain that
does not lead to a ShardX root at all (someone else's proxy with a public
certificate) is checked against webpki-roots instead (`TlsTrust::Public`);
one that leads to a ShardX root but fails is refused.

The two ShardX roots are built in (`proxy_tls::EMBEDDED_ROOTS`): Root A,
SHA-256 `A2:06:B8:58…29:B7`, and Root B, `A1:AA:EC:B1…E8:E2`. For a test
stand set `SHARDX_PROXY_TLS_ROOTS=/path/roots.pem` (primary, then backup): it
replaces them, and the launch hands the file to the engine as
`--shardx-proxy-tls-roots-pem=<base64>`.

## What `launch` does for you

Before spawning the engine the SDK reproduces the launcher's pre-flight:

* **auto-resolve** — fills `"auto"` timezone / language / geolocation from a
  live geo lookup *through the bound proxy* ([`resolve_auto_fields`]).
* **screen strategy** — `CapToHost` on macOS, `UseHost` on Win/Linux
  ([`apply_screen_strategy`]); override via `LaunchOptions::screen_mode`. A phone
  keeps its own screen in every mode; any other window larger than its screen's
  `avail_*` is shrunk to fit in every mode.
* **UDP probe** — decides QUIC + WebRTC policy from a live relay probe
  (SOCKS5 `UDP_ASSOCIATE`, HTTP bound UDP; the launch asks IPv4), inside TLS
  when the launch goes with TLS.
* **TLS check** — an HTTP proxy gets `https://` when TLS on its port passed
  (`LaunchOptions::proxy_tls`), with the sticky floor (and the stand's roots).

## Lower-level building blocks

Everything the façade uses is public and reusable:

```rust
use shardx::{Runtime, FingerprintLibrary, parse_proxy, probe_udp, geo_check_via,
             randomize_hardware, host_screen_size};
```

`Runtime` (download/cache/extract), `FingerprintLibrary` + `Profile`,
`parse_proxy` / `proxy_to_arg` / `proxy_to_arg_tls` / `probe_udp` / `probe_tls` /
`probe_proxy` / `proxy_tls_args`, `geo_check_via`,
`randomize_hardware` / `randomize_platform_version`, `host_*` probes, and the
`screen` / `auto_resolve` helpers.

## Links

* **Site:**  [https://shardx.com](https://shardx.com?utm_source=shardx&utm_medium=referral&utm_campaign=shardx-launcher)
* **Docs:**  [https://docs.shardx.com](https://docs.shardx.com?utm_source=shardx&utm_medium=referral&utm_campaign=shardx-launcher)
* **Usage:** [https://docs.shardx.com/eng/usage-instructions/shardx-browser](https://docs.shardx.com/eng/usage-instructions/shardx-browser?utm_source=shardx&utm_medium=referral&utm_campaign=shardx-launcher)

MIT licensed.
