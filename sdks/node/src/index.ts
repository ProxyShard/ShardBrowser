// Top-level façade — bundles the runtime, fingerprint library, and
// browser launcher. Mirrors the Python `ShardX` class.
import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { chromium, type Browser as PatchrightBrowser } from 'patchright';

import { Browser, type BrowserSession, type LaunchOptions } from './browser.js';
import { checksProxyRoots } from './engineCaps.js';
import { geoCheckVia, type GeoInfo, type GeoProvider } from './geo.js';
import { FingerprintLibrary, Profile } from './profile.js';
import { parseProxy, probeProxy, proxyViaTls } from './proxy.js';
import { randomizeDeviceClaims, randomizeHardware, randomizePlatformVersion } from './randomize.js';
import { Runtime, removeProfileDir, type ProgressCb } from './runtime.js';

export interface ShardXOptions {
  /** Where the engine, Widevine, and bundled fingerprint library live
   *  (defaults to the per-OS app-data dir). */
  cacheDir?: string;
  progress?: ProgressCb;
  /** Per-profile user-data-dir root (cookies, IndexedDB, cache).
   *  Defaults to `./shardx-profiles/` next to the running script. */
  profilesDir?: string;
}

export interface ShardXLaunchOptions extends LaunchOptions {
  /** When true, re-pick hardware_concurrency / device_memory / platform_version before launch. */
  randomize?: boolean;
}

export interface ProxyCheckResult {
  /** The udp* fields are of the way the launch would go: inside TLS when `wouldUseTls`. */
  udpMs: number | null;
  /** What the relay carried (#179); QUIC takes either, WebRTC needs IPv4. */
  udpFamilies: ('ipv4' | 'ipv6')[];
  /** Why no UDP came back; absent when it did. */
  udpError?: string;
  /** HTTP proxy: the UDP tunnel's outside ip:port (Proxy-Public-Address). */
  udpPublicAddress?: string;
  /** HTTP proxy: TLS on its port passed (handshake, certificate, HTTP inside). */
  tls: boolean;
  /** Whose root the proxy's chain led to. */
  tlsTrust?: 'shardx' | 'public';
  /** Why TLS is not usable. */
  tlsError?: string;
  geo: GeoInfo;
  /** A launch with the same `proxyTls` sends https:// to the engine. */
  wouldUseTls: boolean;
  wouldEnableQuic: boolean;
  wouldSetWebrtc: 'auto' | 'tcp_only';
}

export class ShardX {
  readonly runtime: Runtime;
  readonly library: FingerprintLibrary;
  private readonly browser: Browser;

  constructor(opts: ShardXOptions = {}) {
    this.runtime = new Runtime(opts);
    this.library = new FingerprintLibrary(this.runtime);
    this.browser = new Browser(this.runtime);
  }

  /** All bundled fingerprint ids, optionally filtered by `navigator.platform`.
   *  Auto-installs the fingerprint library on first call. */
  async listProfiles(opts: { platform?: string } = {}): Promise<string[]> {
    await this.runtime.install();
    return opts.platform
      ? Array.from(this.library.filter({ platform: opts.platform }))
      : this.library.ids();
  }

  /** Pick a random profile from the library.  Auto-installs on first call. */
  async randomProfile(opts: { platform?: string } = {}): Promise<Profile> {
    const ids = await this.listProfiles(opts);
    if (ids.length === 0) {
      throw new Error(
        `No bundled profiles found${opts.platform ? ` for platform=${opts.platform}` : ''}. Did you call ensureInstalled()?`,
      );
    }
    return this.library.load(ids[Math.floor(Math.random() * ids.length)]);
  }

  // ---- persistent profiles ----
  //
  // A *saved profile* is a frozen, uniquely-id'd copy of a library template
  // (or a random one) enriched with randomized hardware/platform_version — the
  // same thing the desktop launcher does on "create profile". It lives in its
  // own folder `<profilesRoot>/<id>/` together with its browser state, so you
  // can reopen the exact same profile later or delete it.

  /** Create a new persistent profile from a library template (or a random one
   *  when `template` is omitted), enriched with randomized hardware +
   *  platform_version under a fresh unique id, and frozen to disk. Launch it
   *  with `launch(profile, { randomize: false })`.
   *
   *  `refreshRate` is how often the claimed display refreshes, in Hz. No web
   *  API reports it; a page measures it by timing requestAnimationFrame, so
   *  leaving it out is not neutral — the engine then claims 60, what most
   *  machines report, rather than the host's own screen. Frames can only be
   *  slowed, so a rate above the host's panel runs at the panel's. */
  async createProfile(
    template?: string,
    opts: { platform?: string; refreshRate?: number } = {},
  ): Promise<Profile> {
    await this.runtime.install();
    const src =
      template == null
        ? await this.randomProfile({ platform: opts.platform })
        : this.library.load(template);
    const id = randomUUID().replace(/-/g, '');
    const profile = new Profile(src.config, id); // ctor deep-clones
    // Seed hardware by the new id so the pick is stable across reopens.
    randomizeHardware(profile.config, id);
    randomizePlatformVersion(profile.config);
    randomizeDeviceClaims(profile.config);
    if (opts.refreshRate != null) {
      if (!Number.isInteger(opts.refreshRate) || opts.refreshRate < 24 || opts.refreshRate > 480) {
        throw new Error(`refreshRate must be an integer 24..480, got ${opts.refreshRate}`);
      }
      const cfg = profile.config as Record<string, any>;
      cfg.screen = { ...(cfg.screen || {}), refresh_rate: opts.refreshRate };
    }
    this.saveProfile(profile);
    return profile;
  }

  /** Persist a profile's current config to its on-disk folder. Call after
   *  mutating a reopened profile (e.g. `setNoise`) to keep changes. */
  saveProfile(profile: Profile): void {
    mkdirSync(join(this.runtime.profilesRoot, profile.id), { recursive: true });
    writeFileSync(this.profileJsonPath(profile.id), JSON.stringify(profile.config, null, 2));
  }

  /** Reopen a previously created profile by id (same fingerprint + state). */
  openProfile(id: string): Profile {
    const path = this.profileJsonPath(id);
    if (!existsSync(path)) throw new Error(`saved profile '${id}' not found`);
    return new Profile(JSON.parse(readFileSync(path, 'utf8')), id);
  }

  /** Ids of every saved profile, sorted. */
  listSavedProfiles(): string[] {
    const root = this.runtime.profilesRoot;
    if (!existsSync(root)) return [];
    return readdirSync(root, { withFileTypes: true })
      .filter(e => e.isDirectory() && existsSync(join(root, e.name, 'profile.json')))
      .map(e => e.name)
      .sort();
  }

  /** Delete a saved profile and all its state (cookies, cache, …). Waits a few seconds
   *  for a browser still closing on it; throws if it stays. */
  deleteProfile(id: string): void {
    if (!id || id === '.' || id === '..' || /[\\/]/.test(id))
      throw new Error(`invalid profile id '${id}'`);
    removeProfileDir(join(this.runtime.profilesRoot, id));
  }

  private profileJsonPath(id: string): string {
    return join(this.runtime.profilesRoot, id, 'profile.json');
  }

  /**
   * Launch a profile. Get one from `createProfile()` (recommended — a
   * persistent profile), `Profile.fromFile()`, or pass your own config object.
   * Library templates aren't launched directly: go through `createProfile` so
   * each run has a stable identity and the bundled fingerprint library stays
   * untouched.
   *
   * @param profile  A `Profile` (or a raw config object).
   * @param opts.randomize When true, re-roll hw_concurrency / device_memory /
   *   platform_version first. Leave it off for a saved profile or its frozen
   *   fingerprint will drift.
   * All other options forwarded to `Browser.launch` (proxy, cdp, headless, webrtc, screenMode, …).
   */
  async launch(
    profile: Profile | Record<string, unknown>,
    opts: ShardXLaunchOptions = {},
  ): Promise<BrowserSession> {
    if (!(profile instanceof Profile)) {
      if (profile && typeof profile === 'object') {
        profile = new Profile(profile);
      } else {
        throw new TypeError(
          'launch() takes a Profile (or config object). To launch a library ' +
            'template or a random one, call createProfile(...) first, then launch ' +
            'the returned profile.',
        );
      }
    }
    await this.runtime.install();
    if (opts.randomize) {
      randomizeHardware(profile.config, profile.id);
      randomizePlatformVersion(profile.config);
    }
    const { randomize: _r, ...launchOpts } = opts;
    return this.browser.launch(profile, launchOpts);
  }

  /**
   * Launch a profile AND connect patchright in one call.  Returns an
   * object with the patchright `Browser`, the raw `BrowserSession`, and
   * a `close()` that tears both down.
   *
   * Requires `patchright` (`npm install patchright`) as an optional
   * peer-dependency.
   *
   * @example
   * const profile = await sdk.createProfile("win-rtx4060");
   * const { browser, close } = await sdk.session(profile, { proxy: "socks5://…" });
   * try {
   *   const page = await browser.contexts()[0].newPage();
   *   await page.goto("https://example.com");
   * } finally {
   *   await close();
   * }
   */
  async session(
    profile: Profile | Record<string, unknown>,
    opts: ShardXLaunchOptions = {},
  ): Promise<{
    browser: PatchrightBrowser;
    session: BrowserSession;
    close: () => Promise<void>;
  }> {
    const sess = await this.launch(profile, { ...opts, cdp: true });
    if (!sess.cdpUrl) {
      await sess.stop();
      throw new Error('CDP endpoint unavailable — engine failed to expose remote-debugging port');
    }
    let browser: PatchrightBrowser;
    try {
      browser = await chromium.connectOverCDP(sess.cdpUrl);
    } catch (e) {
      // A browser left running keeps the profile.
      await sess.stop();
      throw e;
    }
    return {
      browser,
      session: sess,
      async close() {
        try {
          await browser.close();
        } catch {
          /* ignore */
        }
        await sess.stop();
      },
    };
  }

  /**
   * Validate a proxy URL before binding it to a profile. Returns the same
   * data the launcher uses to decide QUIC + WebRTC policy and TLS to the proxy.
   * SOCKS5 is asked by UDP_ASSOCIATE, an HTTP proxy by bound UDP, with and
   * without TLS side by side (`opts.proxyTls` as in a launch).
   */
  async checkProxy(
    proxyUrl: string,
    opts: { proxyTls?: boolean; geoCheckProvider?: GeoProvider } = {},
  ): Promise<ProxyCheckResult> {
    const parsed = parseProxy(proxyUrl);
    const stickyPath = this.runtime.proxyTlsStickyPath;
    // TLS only for an engine that checks the ShardX proxy roots (an installed one; none counts as older).
    const engineTls = checksProxyRoots(this.runtime.binaryPath);
    const {
      udp: reach,
      tls,
      check,
    } = await probeProxy(parsed, opts.proxyTls, 6000, { stickyPath, both: true, engineTls });
    // The geo request goes the way the launch would: over TLS to the proxy when it would.
    const geo = await geoCheckVia(
      tls ? proxyViaTls(parsed, stickyPath) : parsed,
      opts.geoCheckProvider,
    );
    return {
      udpMs: reach.ms,
      udpFamilies: reach.families,
      ...(reach.error ? { udpError: reach.error } : {}),
      ...(reach.publicAddress ? { udpPublicAddress: reach.publicAddress } : {}),
      tls: check?.ok ?? false,
      ...(check?.trust ? { tlsTrust: check.trust } : {}),
      ...(check?.error ? { tlsError: check.error } : {}),
      geo,
      wouldUseTls: tls,
      wouldEnableQuic: reach.quic,
      wouldSetWebrtc: reach.webrtc ? 'auto' : 'tcp_only',
    };
  }
}

export { hasAutoFields, resolveAutoFields } from './autoResolve.js';
export { Browser, BrowserSession } from './browser.js';
export type { LaunchOptions, ScreenMode, WebRtcMode } from './browser.js';
export { PROXY_TLS_MARKER, checksProxyRoots } from './engineCaps.js';
export { geoCheckVia } from './geo.js';
export type { GeoInfo, GeoProvider } from './geo.js';
export { hostLogicalCores, hostRamBucketGb, hostRamGb, hostScreenSize } from './host.js';
export type { Size } from './host.js';
export { Motion } from './motion.js';
export type { MouseButton, OrientationResult, ScreenAngle } from './motion.js';
export { FingerprintLibrary, Profile, applyEngineVersion, userDataDir } from './profile.js';
export {
  parseProxy,
  probeProxy,
  probeTls,
  probeUdp,
  probeUdpReach,
  proxyTlsArgs,
  proxyToArg,
  proxyViaTls,
  udpReach,
} from './proxy.js';
export type { ParsedProxy, TlsReach, UdpReach } from './proxy.js';
export {
  EMBEDDED_ROOTS,
  PROXY_TLS_ROOTS_ENV,
  ProxyTlsError,
  connectProxyTls,
  readProxyTlsSticky,
  secureProxySocket,
} from './proxyTls.js';
export type { ProxyTlsOptions, ProxyTlsSticky, ProxyTlsTrust } from './proxyTls.js';
export {
  LINUX_PLATFORM_VERSIONS,
  MACOS_PLATFORM_VERSIONS,
  MAC_HW_CONFIGS,
  WINDOWS_PLATFORM_VERSIONS,
  X86_CORES,
  randomizeDeviceClaims,
  randomizeHardware,
  randomizePlatformVersion,
  settlePlatformVersion,
} from './randomize.js';
export { CHROMIUM_VERSION, PUB_BASE, Runtime, defaultCacheDir, hostSpec } from './runtime.js';
export type { Archive, HostSpec, ProgressCb } from './runtime.js';
export { applyScreenStrategy, defaultScreenModeFor } from './screen.js';
export type { ScreenStrategy } from './screen.js';
