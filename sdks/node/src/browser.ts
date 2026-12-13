// Browser launch + lifecycle. Spawns the ShardX engine with the same
// spoofing flags the desktop launcher uses, plus pre-launch:
//
//   • resolveAutoFields    — fill timezone/language/geolocation from a
//     live geo lookup through the bound proxy.
//   • applyScreenStrategy — cap to host monitor (macOS) or replace with
//     the host monitor (Win/Linux), matching the launcher's
//     `clamp_screen_to_real_display` / `--shardx-real-screen` switch.
//   • probeUdpReach        — decide QUIC + WebRTC policy from a live probe
//     (SOCKS5 UDP_ASSOCIATE, HTTP bound UDP): QUIC on either family,
//     WebRTC relay on IPv4 (#179).
//   • probeTls             — TLS to an HTTP proxy on the same port, its
//     certificate checked by the ShardX roots; with `proxyTls` auto the
//     engine gets `https://` when it passed.
//   • ensureWidevine       — the Widevine CDM from Google, put into the
//     profile's user-data-dir before the engine starts.
import { spawn, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { connect } from 'node:net';
import { join } from 'node:path';

import { hasAutoFields, resolveAutoFields } from './autoResolve.js';
import { checksProxyRoots } from './engineCaps.js';
import { type GeoInfo, type GeoProvider } from './geo.js';
import {
  adoptLibraryFields,
  applyAppleWebGpuFeatures,
  applyChromeBrand,
  applyEngineVersion,
  Profile,
  userDataDir,
} from './profile.js';
import {
  parseProxy,
  probeProxy,
  proxyTlsArgs,
  proxyToArg,
  proxyViaTls,
  udpReach,
  type ParsedProxy,
} from './proxy.js';
import { settlePlatformVersion } from './randomize.js';
import { waitProfileReleased, type Runtime } from './runtime.js';
import { applyScreenStrategy, defaultScreenModeFor, type ScreenStrategy } from './screen.js';
import { ensureWidevine, harvestWidevine, installWidevine } from './widevine.js';

export type WebRtcMode = 'auto' | 'block' | 'tcp_only';
/** Legacy alias retained for back-compat; prefer `ScreenStrategy`. */
export type ScreenMode = ScreenStrategy;

const noiseDefault = (): Record<string, Record<string, number | boolean>> => ({
  canvas: { enabled: false, seed: 0 },
  webgl: { enabled: false, seed: 0, intensity: 0 },
  audio: { enabled: false, seed: 0 },
  client_rects: { enabled: false, seed: 0, max_offset: 0 },
  sensors: { enabled: false, seed: 0 },
  fonts: { enabled: false, seed: 0 },
});

/** Deterministic non-zero 32-bit FNV-1a of `<id>::<slot>`. */
function noiseSeed(id: string, slot: string): number {
  let h = 2166136261;
  const s = `${id}::${slot}`;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619);
  h >>>= 0;
  return h === 0 ? 1 : h;
}

/** Add the default noise block when absent, then fill any seed-0 vector with a
 *  stable per-profile value — without it every profile shares seed 0 and gets
 *  an identical canvas/audio/WebGL fingerprint. */
function applyNoiseSeeds(config: Record<string, unknown>, id: string): void {
  let noise = config['noise'] as Record<string, Record<string, unknown>> | undefined;
  if (!noise || typeof noise !== 'object') {
    noise = noiseDefault();
    config['noise'] = noise;
  }
  for (const slot of Object.keys(noise)) {
    const block = noise[slot];
    if (block && typeof block === 'object' && !block['seed']) {
      block['seed'] = noiseSeed(id, slot);
    }
  }
}

export interface LaunchOptions {
  proxy?: string;
  cdp?: boolean;
  /** true, or "light": headless in one process, about half the memory (a page crash closes the browser). */
  headless?: boolean | 'light';
  /** A window without the browser's idle pages (spare tab process, Gemini, preloaded popups). */
  lean?: boolean;
  extraArgs?: string[];
  /** Claim the protected-video support a phone has. Mobile profiles only. */
  androidMedia?: boolean;
  /** No profile name in the address bar and the window title. */
  hideProfileName?: boolean;
  env?: Record<string, string>;
  webrtc?: WebRtcMode;
  webrtcPublicIp?: string;
  /** Override the UDP-probe auto-decision. */
  quic?: boolean;
  /** TLS to an HTTP proxy (same port, `https://` to the engine): undefined = when the TLS check
   *  passes, true = always (the engine refuses a bad certificate itself), false = never. An
   *  engine without the ShardX proxy roots (158.0.8127.36) gets no TLS either way: a warning
   *  for `true`. An https:// proxy is always TLS. */
  proxyTls?: boolean;
  /** Defaults to "cap_to_host" on macOS, "use_host" on Win/Linux. A phone always keeps its own screen. */
  screenMode?: ScreenStrategy;
  probeTimeoutMs?: number;
  /** Custom user-data-dir root. Defaults to ./shardx-profiles/<id>/. */
  userDataDir?: string;
  geoCheckProvider?: GeoProvider;
}

/**
 * Ask the browser to quit with CDP `Browser.close`, the way the launcher closes a
 * profile: it writes out what pages saved and exits, where a signal on Windows
 * ends it on the spot (#130). One masked text frame over a plain socket: Node
 * has no WebSocket before 22. Resolves true when the request went out.
 */
export function closeOverCdp(wsUrl: string, timeoutMs = 2000): Promise<boolean> {
  return new Promise(resolve => {
    const u = new URL(wsUrl);
    const sock = connect(Number(u.port), u.hostname);
    const done = (ok: boolean) => {
      clearTimeout(timer);
      sock.destroy();
      resolve(ok);
    };
    const timer = setTimeout(() => done(false), timeoutMs);
    sock.once('error', () => done(false));
    sock.once('connect', () => {
      const key = randomBytes(16).toString('base64');
      sock.write(
        `GET ${u.pathname} HTTP/1.1\r\nHost: ${u.host}\r\nUpgrade: websocket\r\n` +
          `Connection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\n\r\n`,
      );
    });
    sock.once('data', buf => {
      if (!buf.toString('latin1').startsWith('HTTP/1.1 101')) return done(false);
      const payload = Buffer.from('{"id":1,"method":"Browser.close"}');
      const mask = randomBytes(4);
      const frame = Buffer.alloc(6 + payload.length);
      frame[0] = 0x81;
      frame[1] = 0x80 | payload.length;
      mask.copy(frame, 2);
      for (let i = 0; i < payload.length; i++) frame[6 + i] = payload[i] ^ mask[i % 4];
      sock.write(frame, () => done(true));
    });
  });
}

export class BrowserSession {
  private _stopped = false;

  constructor(
    readonly pid: number,
    readonly userDataDir: string,
    readonly cdpUrl: string | null,
    readonly process: ChildProcess,
    readonly proxyUdpMs: number | null = null,
    readonly quicEnabled: boolean = false,
    readonly webrtcMode: WebRtcMode = 'auto',
    readonly geo: GeoInfo | null = null,
    /** TLS to the proxy: the engine got `https://`. */
    readonly proxyTls: boolean = false,
  ) {}

  /** Closes the browser and resolves once it has let go of the profile. */
  async stop(timeoutMs = 5000): Promise<void> {
    if (this._stopped) return;
    this._stopped = true;
    try {
      await this.end(timeoutMs);
    } finally {
      // Chromium started elevated on Windows restarts itself without admin rights, so the
      // browser holding the profile is not always our process (as the launcher's watch_lock).
      await waitProfileReleased(this.userDataDir, timeoutMs);
    }
  }

  private async end(timeoutMs: number): Promise<void> {
    const running =
      !!this.process.pid && this.process.exitCode === null && this.process.signalCode === null;
    const gone = running
      ? new Promise<void>(resolve => this.process.once('exit', () => resolve()))
      : Promise.resolve();
    const exitsWithin = (ms: number) =>
      new Promise<boolean>(resolve => {
        const t = setTimeout(() => resolve(false), ms);
        void gone.then(() => {
          clearTimeout(t);
          resolve(true);
        });
      });
    // A session with CDP is closed the way the launcher closes it, also once our process is gone
    // (the browser it handed over to); the signals below are what is left when that is not possible.
    if (this.cdpUrl && (await closeOverCdp(this.cdpUrl)) && (await exitsWithin(timeoutMs))) return;
    if (!running) return;
    try {
      this.process.kill('SIGTERM');
    } catch {
      /* already gone */
    }
    if (await exitsWithin(timeoutMs)) return;
    try {
      this.process.kill('SIGKILL');
    } catch {
      /* ignore */
    }
    await exitsWithin(2000);
  }
}

export class Browser {
  constructor(private readonly runtime: Runtime) {}

  async launch(profile: Profile, opts: LaunchOptions = {}): Promise<BrowserSession> {
    // Auto-install on first use (high-level ShardX.launch already does
    // this; the call is here too so low-level Browser.launch users
    // don't have to remember).
    await this.runtime.install();

    const parsed: ParsedProxy | null = opts.proxy ? parseProxy(opts.proxy) : null;

    // ---- pre-launch: UDP probe + TLS choice, auto-resolve, screen strategy ------
    // SOCKS5 relays UDP by UDP_ASSOCIATE, an HTTP proxy by bound UDP, in TLS or not.
    let reach = udpReach(null, null);
    let useTls = false;
    let route: ParsedProxy | null = parsed;
    if (parsed) {
      const stickyPath = this.runtime.proxyTlsStickyPath;
      // An engine without the ShardX proxy roots refuses https:// to our proxy: plain for it.
      const engineTls = checksProxyRoots(this.runtime.binaryPath);
      const probed = await probeProxy(parsed, opts.proxyTls, opts.probeTimeoutMs ?? 6000, {
        stickyPath,
        engineTls,
      });
      reach = probed.udp;
      useTls = probed.tls;
      const tlsError = probed.check?.error;
      if (tlsError && (useTls || opts.proxyTls))
        console.warn(`[shardx] TLS to proxy ${parsed.host}: ${tlsError}`);
      if (reach.error && reach.error !== tlsError)
        console.warn(`[shardx] UDP probe failed for proxy ${parsed.host}: ${reach.error}`);
      // With TLS the SDK's own requests (geo, Widevine) go to the proxy over TLS too.
      if (useTls) route = proxyViaTls(parsed, stickyPath);
    }

    let geo: GeoInfo | null = null;
    if (hasAutoFields(profile.config)) {
      geo = await resolveAutoFields(profile.config, route);
    }

    // A phone keeps its own screen whatever the option says, as in the launcher (#131).
    const mode: ScreenStrategy = profile.claimsMobile
      ? 'profile'
      : (opts.screenMode ?? defaultScreenModeFor(profile.platform));
    applyScreenStrategy(profile.config, mode);
    const proxyUdpMs = reach.ms;
    const quicEnabled = opts.quic ?? (parsed !== null && reach.quic);
    let webrtcMode: WebRtcMode = opts.webrtc ?? 'auto';
    if (webrtcMode === 'auto' && parsed !== null && !reach.webrtc) webrtcMode = 'tcp_only';

    // ---- profile + udd ----------------------------------------------
    const udd = userDataDir(this.runtime, profile.id, opts.userDataDir);
    console.log(`[shardx] profile '${profile.id}' → ${udd}`);
    // Keep the spoofed Chrome version coherent with the installed engine,
    // regardless of where the profile config came from (library / file / dict).
    applyEngineVersion(
      profile.config,
      this.runtime.chromiumVersion,
      this.runtime.greaseBrand,
      this.runtime.greaseVersion,
      this.runtime.tls,
      this.runtime.claimedChromiumVersion(profile.platform, profile.claimsMobile),
    );
    adoptLibraryFields(profile.config, this.runtime.fingerprintsDir);
    applyAppleWebGpuFeatures(profile.config);
    settlePlatformVersion(profile.config);
    if (profile.claimsMobile) applyChromeBrand(profile.config);
    applyNoiseSeeds(profile.config, profile.id);
    const fpFile = join(udd, 'fingerprint.json');
    writeFileSync(fpFile, JSON.stringify(profile.config));

    // Widevine from Google before the first start, through this profile's proxy:
    // Chrome ships with its CDM and this engine does not.
    const cdm = this.runtime.widevineCacheDir;
    await ensureWidevine(cdm, this.runtime.chromiumVersion, route);
    // Keep a newer CDM the engine fetched for itself, then hand the cached one to this profile.
    try {
      harvestWidevine(cdm, udd);
    } catch (e) {
      console.warn(`[shardx] Widevine harvest skipped: ${(e as Error).message}`);
    }
    try {
      installWidevine(cdm, udd);
    } catch (e) {
      console.warn(`[shardx] Widevine not put in place: ${(e as Error).message}`);
    }

    const argv: string[] = [
      `--fingerprint-profile=${fpFile}`,
      `--user-data-dir=${udd}`,
      '--no-first-run',
    ];
    // A Linux profile keeps navigator.gpu and answers the adapter request with
    // nothing, as Chrome on Linux does; the switch would remove the object too.
    if (!profile.hasWebGPU && !profile.claimsLinuxDesktop) argv.push('--disable-features=WebGPU');
    if (opts.androidMedia && profile.claimsMobile) argv.push('--shardx-android-media');
    if (opts.hideProfileName) argv.push('--shardx-hide-profile-name');
    if (!opts.headless && !opts.cdp) {
      argv.push('--restore-last-session', '--hide-crash-restore-bubble');
    }
    // Engine-side real-screen switch only fires on use_host (where the SDK
    // already rewrote screen.* — keep them in sync with the launcher).
    if (mode === 'use_host') argv.push('--shardx-real-screen');
    if (parsed) {
      argv.push(`--proxy-server=${proxyToArg(route ?? parsed)}`);
      // The floor of the irreversible switch, and the stand's roots when set.
      if (useTls) argv.push(...proxyTlsArgs(this.runtime.proxyTlsStickyPath));
      argv.push(quicEnabled ? '--enable-quic' : '--disable-quic');
    }
    if (webrtcMode === 'block') {
      argv.push(
        '--force-webrtc-ip-handling-policy=disable_non_proxied_udp',
        '--shardx-webrtc-policy=block',
      );
    } else if (webrtcMode === 'tcp_only') {
      argv.push(
        '--force-webrtc-ip-handling-policy=disable_non_proxied_udp',
        '--shardx-webrtc-policy=tcp_only',
      );
      // Engine spoofs the public side of ICE candidates with this IP.
      // Match the launcher: ALWAYS resolve when proxy is bound — relying
      // on `geo` from auto-resolve only works when the profile has auto
      // sentinels, otherwise the engine falls back to the host IP.
      let ip = opts.webrtcPublicIp ?? geo?.ip;
      if (ip) argv.push(`--shardx-webrtc-public-ip=${ip}`);
    }
    const cdpMarker = join(udd, 'DevToolsActivePort');
    if (opts.cdp) {
      if (existsSync(cdpMarker)) rmSync(cdpMarker, { force: true });
      // Gates the Motion domain, which every synthesised click and keystroke
      // goes through. Without it `Motion.createPointer` comes back as "wasn't
      // found": the domain is absent from Schema.getDomains and
      // /json/protocol rather than merely disabled, which is what keeps it
      // free when nobody uses it. The launcher passes the same flag.
      argv.push('--remote-debugging-port=0', '--remote-allow-origins=*', '--shardx-automation');
    }
    if (opts.headless) {
      argv.push('--headless=new');
      if (opts.headless === 'light') argv.push('--shardx-light');
    } else if (opts.lean) {
      argv.push('--shardx-lean');
    }
    if (opts.extraArgs) argv.push(...opts.extraArgs);

    const child = spawn(this.runtime.binaryPath, argv, {
      env: { ...process.env, ...(opts.env ?? {}) },
      stdio: 'ignore',
      detached: process.platform !== 'win32',
    });

    const cdpUrl = opts.cdp ? await readCdpEndpoint(udd, 15_000) : null;
    return new BrowserSession(
      child.pid!,
      udd,
      cdpUrl,
      child,
      proxyUdpMs,
      quicEnabled,
      webrtcMode,
      geo,
      useTls,
    );
  }
}

async function readCdpEndpoint(udd: string, timeoutMs: number): Promise<string | null> {
  const marker = join(udd, 'DevToolsActivePort');
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (existsSync(marker)) {
      try {
        const firstLine = readFileSync(marker, 'utf8').split('\n')[0].trim();
        const port = parseInt(firstLine, 10);
        if (!Number.isNaN(port)) {
          const r = await fetch(`http://127.0.0.1:${port}/json/version`);
          if (r.ok) {
            const data = (await r.json()) as { webSocketDebuggerUrl?: string };
            if (data.webSocketDebuggerUrl) return data.webSocketDebuggerUrl;
          }
        }
      } catch {
        /* keep polling */
      }
    }
    await new Promise(r => setTimeout(r, 100));
  }
  return null;
}
