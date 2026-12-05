# @proxyshard/shardx (Node)

Self-contained Node/TypeScript SDK for the **ShardBrowser anti-detect
browser**.

ShardBrowser is a free, open-source project. It works with any HTTP/SOCKS5 proxy. Disclosure: the maintainers also work as contractors for ShardX, a proxy provider. ShardX does not own or fund this project.

Does **not** depend on the desktop launcher. On first use it downloads
the patched Chromium 158 engine and the 220-profile fingerprint library
from our CDN into a local cache, then launches isolated browser sessions on
demand. The Widevine CDM comes from Google's component update server, as
Chrome gets it, and is put into each profile before it starts.

Driven by [patchright](https://github.com/Kaliiiiiiiiii-Vinyzu/patchright)
(stealth-patched Playwright) — `sdk.session()` returns a ready-to-use
`Browser` instance, no manual `connectOverCDP` plumbing.

## Install

```bash
npm install @proxyshard/shardx
```

Supported hosts: **macOS arm64**, **Windows x64**, **Linux x64**. Node ≥ 18.

### Linux system dependencies

The bundled Chromium engine needs `unzip` + the standard set of shared
libraries any Chromium fork links against. On a fresh Debian / Ubuntu:

```bash
sudo apt install -y \
  unzip ca-certificates fonts-liberation \
  libnss3 libnspr4 libatk1.0-0 libatk-bridge2.0-0 libcups2 \
  libxkbcommon0 libxcomposite1 libxdamage1 libxfixes3 libxrandr2 \
  libgbm1 libpango-1.0-0 libcairo2 libasound2 libxshmfence1
```

When launching as **root** or inside **Docker**, pass `--no-sandbox` and
`--disable-dev-shm-usage` via `extraArgs`:

```ts
await sdk.session(profile, { extraArgs: ["--no-sandbox", "--disable-dev-shm-usage"] });
```

## Quick start

```ts
import { ShardX } from "@proxyshard/shardx";

const sdk = new ShardX();
// Engine + fingerprint library auto-download from CDN (Widevine from Google) on
// the first session/launch/listProfiles call (~200 MB once, etag-cached
// afterward).  No separate install step.

// Create a persistent profile from a library template (or createProfile() for
// a random one). Library templates aren't launched directly — this freezes an
// enriched copy under a unique id you can return to. Do it once.
const profile = await sdk.createProfile("win-rtx4060");

// Launch + drive in one call. Returns the patchright Browser.
const { browser, session, close } = await sdk.session(profile, {
  proxy: "socks5://user:pass@host:port",
});
try {
  const ctx = browser.contexts()[0];
  const page = await ctx.newPage();
  await page.goto("https://browserleaks.com/quic");
  console.log(await page.title());

  // Inspect what the SDK resolved before launch:
  console.log(session.geo);             // { countryCode: 'DE', timezone: 'Europe/Berlin', ... }
  console.log(session.proxyUdpMs,       // UDP RTT in ms or null
              session.proxyTls,         // boolean: TLS to the proxy (https:// to the engine)
              session.quicEnabled,      // boolean
              session.webrtcMode);      // "auto" | "tcp_only" | "block"
} finally {
  await close();                        // tears down patchright + the engine
}
```

### Random profile

```ts
// createProfile() with no id freezes a random library template (filter the
// pool with { platform: "Windows" }). It already randomises hw_concurrency /
// RAM / platform_version once, at creation.
const profile = await sdk.createProfile(undefined, { platform: "Windows" });
const { browser, close } = await sdk.session(profile);
try {
  const page = await browser.contexts()[0].newPage();
  // ...
} finally {
  await close();
}
```

### Discover bundled profiles

```ts
console.log(sdk.listProfiles().slice(0, 5));
// [ 'linux-gt1030', 'linux-gtx1050', 'mac-m1-air13', 'mac-m1-imac24', 'mac-m1-max-mbp14' ]

console.log(sdk.listProfiles({ platform: "Windows" }).slice(0, 5));

const profile = sdk.randomProfile({ platform: "macOS" });
console.log(profile.id, profile.config.webgl.renderer);
```

### Validate a proxy before binding

```ts
console.log(await sdk.checkProxy("socks5://user:pass@host:port"));
// {
//   udpMs: 142,
//   udpFamilies: ['ipv4', 'ipv6'],   // what the relay carried
//   // udpError: "... (HTTP 407)"    // only when no UDP came back
//   // udpPublicAddress: "…:40000"   // HTTP proxy: the UDP tunnel's outside ip:port
//   tls: false,                      // HTTP proxy: TLS on its port passed
//   // tlsTrust: "shardx" | "public", tlsError: "…"
//   geo: { countryCode: 'DE', timezone: 'Europe/Berlin', ... },
//   wouldUseTls: false,              // a launch would send https:// to the engine
//   wouldEnableQuic: true,
//   wouldSetWebrtc: 'auto',
// }
```

SOCKS5 is asked by `UDP_ASSOCIATE`. An `http://` proxy is asked by bound UDP
(`Connect-UDP-Bind`, draft-ietf-masque-connect-udp-listen): one tunnel, a
context per STUN server. Plain CONNECT-UDP (one target per request) is gone:
a proxy that answers it with 400, or 101 without `Connect-UDP-Bind`, has no
UDP. `checkProxy(url, { proxyTls })` takes the same TLS choice as a launch;
the `udp*` fields are of the way that launch would go (inside TLS when
`wouldUseTls`).

### TLS to an HTTP proxy

A ShardX proxy answers TLS on the same port as plain HTTP. With TLS the
engine gets `https://user:pass@host:port`, and CONNECT and UDP both go
inside TLS, so nobody between you and the proxy sees the traffic or the
login.
With TLS the SDK's own requests before the launch (the geo lookup, the
Widevine download) go to the proxy over TLS too, with the same check of its
certificate: undici gets our connection to the proxy (`connectProxyTls`; its
own `proxyTls` would send the proxy's IP as SNI), the Widevine download wraps
its socket with `secureProxySocket`. The sites behind the proxy (the geo
service, Google) keep Node's ordinary public roots.

```ts
await sdk.launch(profile, { proxy: "http://user:pass@1.2.3.4:8080" });                    // TLS if the check passes
await sdk.launch(profile, { proxy: "http://user:pass@1.2.3.4:8080", proxyTls: true });    // always TLS
await sdk.launch(profile, { proxy: "http://user:pass@1.2.3.4:8080", proxyTls: false });   // never
```

TLS needs an engine that checks the ShardX roots: the SDK looks for the
`shardx-proxy-tls-floor` mark in the engine's code (the framework on macOS,
`chrome.dll` on Windows, the binary on Linux; `checksProxyRoots`). An older
engine (158.0.8127.36) checks the proxy against the system roots and refuses
it, so an `http://` proxy goes to it without TLS whatever `proxyTls` says
(`true` prints a warning); an `https://` proxy is left as given.
`checkProxy` counts the installed engine the same way (none installed counts
as older) in `wouldUseTls`, and `tlsError` says why.

`proxyTls` left out (the default) checks plain and TLS side by side and
takes TLS when it passed. `true` sends `https://` even when the check failed
(the engine checks the certificate itself and refuses a bad one; a warning
is printed); an `https://` proxy is always TLS. `probeTls(parsed)` runs the
check alone and resolves `{ ok, ms, trust, error?, udp }`.

The check (`connectProxyTls`): TLS 1.3, no SNI for an IP, ALPN `http/1.1`.
The chain must lead to one of the two ShardX roots (primary, backup), the
leaf must name the IP or host you connected to, be in date and for
`serverAuth`. On top, an irreversible switch: a chain from the backup root
makes the primary distrusted for good, and an intermediate
`ShardX Proxy Intermediate G<N>` makes every generation below `N` refused.
Both live in `proxy_tls_sticky.json` in the cache folder, only ever go up,
and reach the engine as `--shardx-proxy-tls-floor=<0|1>,<N>`. A chain that
does not lead to a ShardX root at all (someone else's proxy with a public
certificate) is checked against Node's bundled public roots instead
(`trust: "public"`); one that leads to a ShardX root but fails is refused.
OpenSSL verifies against one store of both; the peer's chain is then followed
by signature (`X509Certificate.checkIssued` + `verify`) to tell whose root it
reached, before anything is written to the socket.

The two ShardX roots are built in (`EMBEDDED_ROOTS`, src/proxyTls.ts):
Root A, SHA-256 `A2:06:B8:58…29:B7`, and Root B, `A1:AA:EC:B1…E8:E2`. For a
test stand set `SHARDX_PROXY_TLS_ROOTS=/path/roots.pem` (primary, then
backup): it replaces them, and the launch hands the file to the engine as
`--shardx-proxy-tls-roots-pem=<base64>`.

## Headless and light mode

```ts
await sdk.session(profile, { headless: true });     // no window
await sdk.session(profile, { headless: "light" });  // one process
await sdk.session(profile, { lean: true });         // lighter window
```

Headless starts without what only a window needs (the spare tab process,
the Gemini extension, preloaded address bar popups) and runs four processes
instead of nine: on a Mac a typical page takes about 280 MB instead of 450.
Light mode puts the whole browser in one process, about 190 MB on the same
page, but a crash of any page closes the browser; on Linux it uses as much
memory as plain headless. `lean: true` gives a window the same diet. Pages see the
same profile in every mode.

## Persistent profiles

`listProfiles()` / `randomProfile()` hand back **library templates** — launch
one and it re-reads the same template every time. For a profile you can
**return to** (same fingerprint *and* cookies/cache) or **delete**, create a
*saved profile*: it freezes a template (or a random one) with randomized
hardware/platform_version under a fresh unique id in its own folder
`<cache>/profiles/<id>/`, exactly like the desktop launcher's "create profile".

```ts
const sdk = new ShardX();

// Create once (random template, or pass a library id like "win-rtx4060").
const profile = await sdk.createProfile();
console.log(profile.id);

console.log(sdk.listSavedProfiles());     // ['<id>', ...]

// Launch it. randomize stays false → the frozen fingerprint is stable;
// cookies/cache persist in the profile's folder across runs.
const { browser, close } = await sdk.session(profile);
// ...
await close();

// Later — even a different process — reopen by id: same fingerprint + state.
const reopened = sdk.openProfile("<id>");

// Remove the profile and all its state when you're done. A browser still closing
// on it is waited for a few seconds; a profile that cannot be removed throws.
sdk.deleteProfile("<id>");
```

Saved profiles never touch the bundled S3 library: templates stay read-only in
`<cache>/fingerprints/*.json`, saved profiles live in `<cache>/profiles/<id>/`
(holding `profile.json` + the browser's user-data-dir).

## Human input and finger gestures

`Motion` is the engine's own input domain: pointer trajectories that obey
Fitts's law, key-by-key typing with log-normal gaps, and the gestures a cursor
cannot make. It runs inside the browser process — nothing is injected into the
page — and it does not appear in `/json/protocol`, so a page cannot discover it.

```ts
import { ShardX, Motion } from "@proxyshard/shardx";

const { browser, session } = await sdk.session(profile);
const page = await browser.newPage();
// Motion acts on a page's widget, so it attaches to a page.
const motion = await Motion.attach(page);

// desktop profile
await motion.createPointer(20, 20);
await motion.glideTo(640, 360, 220);   // 220 = the field's real width
await motion.tap();
await motion.enterText("hello there");
await motion.destroyPointer();

// phone profile
await motion.touchSwipe(200, 600, 200, 200, true);   // scroll and fling
await motion.touchLongPress(200, 300);               // context menu
await motion.pinch(200, 400, 2);                     // zoom in
const o = await motion.setOrientation(90);
// o → { angle: 90, type: "landscape-primary", screenWidth: 844, ... }
```

A profile that claims a touchscreen has no cursor, and the core enforces it
both ways: the pointer commands are refused on such a profile, and the finger
commands are refused on every other. There is no `touchScroll` and no fling
command — gestures are built in the browser out of the touch stream, so a real
swipe produces the scroll and the fling with the velocity the browser's own
tracker fitted. `touchDrag` differs from `touchSwipe` in the wait before the
travel: that wait is when a page's drag-and-drop starts, and a stroke that
begins earlier is a scroll.

`setOrientation` is physical and takes time — the sensors move first and the
picture commits at the end, the order a handset produces. It returns once the
new angle has reached the page, so `screen.width` read straight after is
already the turned one.

## Anti-fingerprint noise

Per-vector noise (canvas / WebGL / audio / DOMRect / sensors / fonts) is **off
by default**. `setNoise(...)` is **declarative** — exactly the vectors you list
are enabled (with soft defaults), every other one is turned off:

```ts
profile.setNoise("canvas", "audio", "webgl");   // only these three on
profile.setNoise("canvas");                       // audio + webgl now off again
profile.setNoise();                               // all off
sdk.saveProfile(profile);                          // persist the choice
```

Leave `client_rects` (DOMRect) off: noised DOM sizes are values no real
Chrome reports, and sites detect them.

Seeds are derived **per-profile** at launch — stable across runs, unique per
profile — so two profiles with the same vectors enabled still produce different
canvas/audio/WebGL fingerprints. Soft defaults: WebGL `intensity 0.0005`,
DOMRect `maxOffset 1`.

## Pre-launch checks

Every call to `sdk.session()` / `sdk.launch()` runs the same pre-spawn
pipeline the desktop launcher uses:

1. **`resolveAutoFields`** — if the profile has `"auto"` sentinels for
   `timezone`, `navigator.language`, or `geolocation.mode`, the SDK
   makes a live geo lookup through the bound proxy (`ip-api.com` by
   default). Concrete values get written back: timezone (from the API,
   never a static table), `accept_language` chain, `languages`,
   `icu_locale` (always overwritten so `Intl.*` matches
   `navigator.language`), and lat/lng. Proxy-via failure → direct geo
   → host `Intl.DateTimeFormat().resolvedOptions().timeZone` as
   last-resort fallback. The resolved geo is surfaced on
   `session.geo`.
2. **`applyScreenStrategy`** — see below.
3. **`probeUdpReach`** / **`probeTls`** — a STUN round-trip through the
   proxy: SOCKS5 by UDP_ASSOCIATE, HTTP by bound UDP (one tunnel, a context
   per STUN server), inside TLS when the launch goes with TLS (see "TLS to an
   HTTP proxy"). The launch asks IPv4. QUIC stays on if either family
   answers; WebRTC uses the relay only with IPv4 and otherwise switches to
   `tcp_only`. If neither answers, QUIC is force-disabled too.

### Screen strategy

`screenMode` option to `session()` / `launch()`:

* **`"profile"`** — keep whatever the fingerprint claims.
* **`"cap_to_host"`** — *macOS default.* If the host monitor is smaller
  than the FP screen, scale `screen.*` + `window.*` down proportionally;
  otherwise no-op.
* **`"use_host"`** — *Windows / Linux default.* Overwrite `screen.*`
  with the real monitor (minus a 40 px Windows taskbar) and recompute
  `window.outer*` / `window.inner*`.

Default mode is picked from `navigator.platform`. A phone profile keeps its
own screen in every mode; any other window larger than its screen's
`avail_*` is shrunk to fit in every mode. Override per launch:

```ts
await sdk.session(profile, { screenMode: "profile" });
```

### Host-aware hardware randomisation

`randomize: true` re-picks `hardware_concurrency`, `device_memory`, and
`platform_version` before the launch — using the same logic as the
desktop launcher:

* **macOS** profiles use the curated `MAC_HW_CONFIGS` table by id.
* **Windows / Linux** profiles bracket the host's logical CPU count
  within `[host − 4, host + 2]` from the real x86 set
  `[4, 6, 8, 12, 16, 20, 24, 28, 32]`; `device_memory` is floored by
  core count (≥ 12 → 16, else 8) and capped by `hostRamBucketGb()`
  (8 / 16 / 32 GiB bucketed from `sysctl hw.memsize` / `/proc/meminfo`
  / `Get-CimInstance Win32_ComputerSystem`).

So a profile launched on an 8-core / 16 GB laptop will never claim
32 cores / 128 GB of RAM.

### Override fingerprint fields

```ts
const profile = sdk.library
  .load("win-rtx4060")
  .withOverride({
    name: "my-account",
    timezone: "Europe/Berlin",
    navigator: { language: "de-DE" },
  });

const { browser, close } = await sdk.session(profile, { proxy: "socks5://..." });
```

### Use your own fingerprint JSON

```ts
import { Profile } from "@proxyshard/shardx";

const profile = Profile.fromFile("/path/to/my-custom.json");
const { browser, close } = await sdk.session(profile);
```

### WebRTC policy

```ts
await sdk.session(profile, {
  proxy: "socks5://...",
  webrtc: "tcp_only",                // "auto" (default) | "block" | "tcp_only"
  webrtcPublicIp: "203.0.113.42",    // advertised in ICE candidates
});
```

### Progress callback during the first-run download

The first `session`/`launch`/`listProfiles` triggers the download.  Hook
it with a progress callback on the constructor:

```ts
const sdk = new ShardX({
  progress: (label, received, total) => {
    const pct = total ? Math.floor((received / total) * 100) : 0;
    console.log(`${label}: ${pct}%`);
  },
});
const profile = await sdk.createProfile("win-rtx4060");
const { browser, close } = await sdk.session(profile);
```

## Advanced: raw launch without patchright

If you'd rather drive the browser with a different CDP client (raw
`chrome-remote-interface`, puppeteer-core's `connect`, your own
WebSocket), skip `session()` and use `launch()` directly:

```ts
const profile = await sdk.createProfile("win-rtx4060");
const sess = await sdk.launch(profile, { proxy: "socks5://...", cdp: true });
console.log(sess.cdpUrl);              // ws://127.0.0.1:54113/devtools/browser/...
// ... drive it yourself ...
await sess.stop();
```

`launch()` runs the same pre-launch pipeline (auto-resolve, screen
strategy, UDP probe, hw randomisation) and returns a `BrowserSession`
with `cdpUrl`, `geo`, `proxyUdpMs`, `proxyTls`, `quicEnabled`, `webrtcMode`,
`userDataDir`, and `stop()`.

## Cache layout

```
~/Library/Application Support/shardx-sdk/    (mac)
%LOCALAPPDATA%\shardx-sdk\                   (win)
~/.cache/shardx-sdk/                         (linux)
├── manifest.json             ← etag cache
├── proxy_tls_sticky.json     ← floor of the proxy TLS check (only goes up)
├── widevine-cdm/             ← Widevine CDM from Google, rechecked every 5 h
├── ShardX-Mac-arm64/         ← extracted engine
├── fingerprints/             ← 220 bundled .json templates (read-only)
└── profiles/<id>/            ← saved profile (createProfile) + its state
    ├── profile.json          ← the frozen fingerprint config
    └── …                     ← user-data-dir: cookies, IndexedDB, cache
```

Override:

```ts
const sdk = new ShardX({ cacheDir: "/data/shardx" });
```

## Install the engine ahead of time

The first launch downloads the engine, the protected-video module and the
fingerprint library. To do it beforehand, for example while building a Docker
image:

```bash
npx shardx install             # once the package is installed
npx shardx install --force     # download again even when up to date
npx shardx install --cache-dir /opt/shardx
```

## Update the runtime

The SDK auto-checks remote etags on the first `session`/`launch`/`listProfiles`
call of each process and re-downloads anything that changed.  To force a
re-download mid-process:

```ts
await sdk.runtime.install({ force: true });
```

## License

MIT (this SDK). The Chromium-fork engine binary it downloads at
runtime is a closed-source product — see the
[main repo](https://github.com/ProxyShard/ShardBrowser) for engine
licensing.
