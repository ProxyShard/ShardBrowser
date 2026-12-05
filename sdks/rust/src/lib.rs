//! # ShardX Rust SDK
//!
//! Self-contained SDK for the [ShardX](https://shardx.com?utm_source=shardx&utm_medium=referral&utm_campaign=shardx-launcher)
//! anti-detect browser. Mirrors the Python (`shardx`) and Node
//! (`@proxyshard/shardx`) SDKs: on first use it downloads the engine and the
//! bundled fingerprint library from the ProxyShard CDN into a per-user cache
//! dir (the Widevine CDM from Google), then launches isolated profiles with
//! the same spoofing flags the desktop launcher uses.
//!
//! ```no_run
//! use shardx::{ShardX, ShardXOptions, LaunchOptions};
//!
//! # #[cfg(feature = "control")]
//! # async fn run() -> anyhow::Result<()> {
//! let sdk = ShardX::new(ShardXOptions::default())?;
//!
//! // Launch a random profile through a proxy AND attach a CDP browser.
//! let profile = sdk.create_profile(None).await?;
//! let session = sdk
//!     .session(profile, LaunchOptions {
//!         proxy: Some("socks5://user:pass@host:1080".into()),
//!         ..Default::default()
//!     })
//!     .await?;
//!
//! let _page = session.new_page("https://example.com").await?;
//! // ... drive `session.browser` (chromiumoxide) ...
//! session.close().await?;
//! # Ok(())
//! # }
//! ```

mod auto_resolve;
mod browser;
mod connect_udp;
pub mod engine_caps;
#[cfg(feature = "control")]
mod control;
#[cfg(feature = "control")]
pub mod motion;
mod geo;
mod host;
mod languages;
mod profile;
mod proxy;
pub mod proxy_tls;
mod randomize;
mod runtime;
mod screen;
mod widevine;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use rand::seq::SliceRandom;
use serde_json::Value;

pub use auto_resolve::{has_auto_fields, resolve_auto_fields};
pub use browser::{Browser, BrowserSession, LaunchOptions, WebRtcMode};
#[cfg(feature = "control")]
pub use chromiumoxide;
#[cfg(feature = "control")]
pub use control::Session;
#[cfg(feature = "control")]
pub use motion::Motion;
pub use geo::{geo_check_via, GeoInfo};
pub use host::{host_logical_cores, host_ram_bucket_gb, host_ram_gb, host_screen_size, Size};
pub use profile::{apply_engine_version, user_data_dir, FingerprintLibrary, Profile};
pub use proxy::{
    parse_proxy, probe_proxy, probe_tls, probe_udp, probe_udp_reach, proxy_tls_args, proxy_to_arg, proxy_to_arg_tls,
    ParsedProxy, ProxyProbe, ProxyScheme, TlsReach, UdpReach,
};
pub use proxy_tls::TlsTrust;
pub use randomize::{
    mac_hw_configs, randomize_device_claims, randomize_hardware, randomize_platform_version, settle_platform_version,
    LINUX_PLATFORM_VERSIONS, MACOS_PLATFORM_VERSIONS, WINDOWS_PLATFORM_VERSIONS, X86_CORES,
};
pub use runtime::{
    default_cache_dir, host_spec, Archive, HostSpec, ProgressCb, Runtime, CHROMIUM_VERSION,
    PUB_BASE,
};
pub use screen::{apply_screen_strategy, default_screen_mode_for, ScreenStrategy};

/// Construction options for [`ShardX`].
#[derive(Default)]
pub struct ShardXOptions {
    /// Where the engine, Widevine, and fingerprint library live
    /// (defaults to the per-OS app-data dir — see [`default_cache_dir`]).
    pub cache_dir: Option<PathBuf>,
    /// Per-profile user-data-dir root. Defaults to `<cache_dir>/profiles/`.
    pub profiles_dir: Option<PathBuf>,
    /// Optional download-progress callback `(label, received, total)`.
    pub progress: Option<ProgressCb>,
}

/// Result of [`ShardX::check_proxy`] — the same data the launcher uses to
/// decide QUIC + WebRTC policy and TLS to the proxy. The `udp_*` fields are of
/// the way the launch would go: inside TLS when `would_use_tls`.
#[derive(Debug, Clone)]
pub struct ProxyCheckResult {
    pub udp_ms: Option<u128>,
    /// What the relay carried, "ipv4" / "ipv6" (#179); QUIC takes either, WebRTC needs IPv4.
    pub udp_families: Vec<&'static str>,
    /// Why no UDP came back; None when it did.
    pub udp_error: Option<String>,
    /// HTTP proxy: the UDP tunnel's outside address (`Proxy-Public-Address`).
    pub udp_public_address: Option<std::net::SocketAddr>,
    /// HTTP proxy: TLS on its port passed (handshake, certificate, HTTP inside).
    pub tls: bool,
    /// Whose root the proxy's chain led to, when TLS passed.
    pub tls_trust: Option<TlsTrust>,
    /// Why TLS is not usable, when the check ran.
    pub tls_error: Option<String>,
    pub geo: GeoInfo,
    /// A launch with the same `proxy_tls` sends `https://` to the engine.
    pub would_use_tls: bool,
    pub would_enable_quic: bool,
    pub would_set_webrtc: WebRtcMode,
}

/// Fresh 128-bit hex id for a saved profile (its folder + state key).
fn new_profile_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

/// Top-level façade — bundles the runtime, fingerprint library, and browser
/// launcher. Mirrors the Python `ShardX` class / Node `ShardX`.
pub struct ShardX {
    pub runtime: Arc<Runtime>,
    library: FingerprintLibrary,
    browser: Browser,
}

impl ShardX {
    pub fn new(opts: ShardXOptions) -> Result<Self> {
        let runtime = Arc::new(Runtime::new(
            opts.cache_dir,
            opts.profiles_dir,
            opts.progress,
        )?);
        Ok(Self {
            library: FingerprintLibrary::new(runtime.clone()),
            browser: Browser::new(runtime.clone()),
            runtime,
        })
    }

    /// All bundled fingerprint ids, optionally filtered by `navigator.platform`
    /// substring. Auto-installs the fingerprint library on first call.
    pub async fn list_profiles(&self, platform: Option<&str>) -> Result<Vec<String>> {
        self.runtime.install(false).await?;
        Ok(match platform {
            Some(p) => self.library.filter(Some(p)),
            None => self.library.ids(),
        })
    }

    /// Pick a random profile from the library. Auto-installs on first call.
    pub async fn random_profile(&self, platform: Option<&str>) -> Result<Profile> {
        let ids = self.list_profiles(platform).await?;
        let id = ids.choose(&mut rand::thread_rng()).ok_or_else(|| {
            anyhow!(
                "No bundled profiles found{}.",
                platform.map(|p| format!(" for platform={p}")).unwrap_or_default()
            )
        })?;
        self.library.load(id)
    }

    // ---- persistent profiles -------------------------------------------
    //
    // A *saved profile* is a frozen, uniquely-id'd copy of a library template
    // (or a random one) enriched with randomized hardware/platform_version —
    // the same thing the desktop launcher does on "create profile". It lives
    // in its own folder `<profiles_root>/<id>/` together with its browser
    // state, so you can reopen the exact same profile later or delete it.

    /// Create a new persistent profile from a library template (or a random
    /// template when `template` is `None`), enriched with randomized
    /// hardware + platform_version under a fresh unique id, and frozen to disk.
    /// Pass the returned profile straight to `launch` / `session`.
    pub async fn create_profile(&self, template: Option<&str>) -> Result<Profile> {
        self.create_profile_with(template, None).await
    }

    /// `create_profile` plus the claimed display refresh rate in Hz.
    ///
    /// No web API reports the refresh rate; a page measures it by timing
    /// requestAnimationFrame. Leaving it out is not neutral — the engine then
    /// claims 60, which is what most machines report, rather than the host's
    /// own screen. Frames can only be slowed, so a rate above the host's panel
    /// runs at the panel's.
    pub async fn create_profile_with(
        &self,
        template: Option<&str>,
        refresh_rate: Option<u32>,
    ) -> Result<Profile> {
        self.runtime.install(false).await?;
        let mut config = match template {
            Some(id) => self.library.load(id)?.config,
            None => self.random_profile(None).await?.config,
        };
        let id = new_profile_id();
        // Seed hardware by the new id so the pick is stable across reopens.
        randomize_hardware(&mut config, Some(&id));
        randomize_platform_version(&mut config);
        randomize_device_claims(&mut config);
        if let Some(hz) = refresh_rate {
            if !(24..=480).contains(&hz) {
                anyhow::bail!("refresh_rate must be 24..480, got {hz}");
            }
            let obj = config
                .as_object_mut()
                .ok_or_else(|| anyhow!("fingerprint config is not an object"))?;
            let screen = obj
                .entry("screen")
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            match screen.as_object_mut() {
                Some(o) => {
                    o.insert("refresh_rate".into(), serde_json::json!(hz));
                }
                None => anyhow::bail!("`screen` is not an object"),
            }
        }
        let profile = Profile::new(config, Some(id));
        self.save_profile(&profile)?;
        Ok(profile)
    }

    /// Persist a profile's current config to its on-disk folder. Call this
    /// after mutating a reopened profile (e.g. `set_noise`) to keep changes.
    pub fn save_profile(&self, profile: &Profile) -> Result<()> {
        let path = self.profile_json_path(&profile.id);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, serde_json::to_string_pretty(&profile.config)?)?;
        Ok(())
    }

    /// Reopen a previously created profile by id (same fingerprint + state).
    pub fn open_profile(&self, id: &str) -> Result<Profile> {
        let path = self.profile_json_path(id);
        if !path.exists() {
            return Err(anyhow!("saved profile '{id}' not found"));
        }
        let config: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        Ok(Profile::new(config, Some(id.to_string())))
    }

    /// Ids of every saved profile, sorted.
    pub fn list_saved_profiles(&self) -> Result<Vec<String>> {
        let root = self.runtime.profiles_root();
        let mut out = Vec::new();
        if root.exists() {
            for entry in fs::read_dir(&root)? {
                let entry = entry?;
                if entry.path().join("profile.json").exists() {
                    if let Some(name) = entry.file_name().to_str() {
                        out.push(name.to_string());
                    }
                }
            }
        }
        out.sort();
        Ok(out)
    }

    /// Delete a saved profile and all its state (cookies, cache, …). Waits a few seconds
    /// for a browser still closing on it; fails if it stays.
    pub fn delete_profile(&self, id: &str) -> Result<()> {
        if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\']) {
            return Err(anyhow!("invalid profile id '{id}'"));
        }
        let dir = self.runtime.profiles_root().join(id);
        runtime::remove_profile_dir(&dir, runtime::PROFILE_RELEASE_WAIT, |p| fs::remove_dir_all(p))
    }

    fn profile_json_path(&self, id: &str) -> PathBuf {
        self.runtime.profiles_root().join(id).join("profile.json")
    }

    /// Launch a `Profile`. Get one from [`ShardX::create_profile`] (the
    /// recommended path — a persistent profile frozen from a library template
    /// or a random one), [`Profile::from_file`], or [`Profile::new`] for your
    /// own config. Library templates are never launched directly — go through
    /// `create_profile` so each run has a stable identity and the bundled
    /// fingerprint library stays untouched.
    ///
    /// `opts.randomize` re-rolls hardware_concurrency / device_memory /
    /// platform_version before launch (off by default; leave it off for a
    /// saved profile or its frozen fingerprint will drift).
    pub async fn launch(
        &self,
        mut profile: Profile,
        opts: LaunchOptions,
    ) -> Result<BrowserSession> {
        self.runtime.install(false).await?;
        if opts.randomize {
            let id = profile.id.clone();
            randomize_hardware(&mut profile.config, Some(&id));
            randomize_platform_version(&mut profile.config);
        }
        self.browser.launch(profile, opts).await
    }

    /// Launch a profile **and connect a CDP browser** in one call (forces
    /// `cdp = true`). Returns a [`Session`] that owns both the driven
    /// `chromiumoxide` browser and the engine process; call
    /// [`Session::close`] to tear both down.
    ///
    /// Requires the default `control` feature.
    #[cfg(feature = "control")]
    pub async fn session(
        &self,
        profile: Profile,
        mut opts: LaunchOptions,
    ) -> Result<Session> {
        opts.cdp = true;
        let engine = self.launch(profile, opts).await?;
        if engine.cdp_url.is_none() {
            let mut engine = engine;
            let _ = engine.stop().await;
            return Err(anyhow!(
                "CDP endpoint unavailable — engine failed to expose remote-debugging port"
            ));
        }
        Session::connect(engine).await
    }

    /// Launch with the CDP endpoint enabled but **without** attaching a
    /// driver — returns the raw [`BrowserSession`]; connect your own CDP
    /// client to [`BrowserSession::cdp_url`]. Always available (no `control`
    /// feature needed).
    pub async fn launch_cdp(
        &self,
        profile: Profile,
        mut opts: LaunchOptions,
    ) -> Result<BrowserSession> {
        opts.cdp = true;
        let mut session = self.launch(profile, opts).await?;
        if session.cdp_url.is_none() {
            let _ = session.stop().await;
            return Err(anyhow!(
                "CDP endpoint unavailable — engine failed to expose remote-debugging port"
            ));
        }
        Ok(session)
    }

    /// Validate a proxy URL before binding it to a profile. SOCKS5 is asked by
    /// UDP_ASSOCIATE, an HTTP proxy by bound UDP, with and without TLS side by
    /// side; `proxy_tls` as in [`LaunchOptions::proxy_tls`].
    pub async fn check_proxy(&self, proxy_url: &str) -> Result<ProxyCheckResult> {
        self.check_proxy_tls(proxy_url, None).await
    }

    /// [`ShardX::check_proxy`] with the TLS choice of a launch.
    pub async fn check_proxy_tls(&self, proxy_url: &str, proxy_tls: Option<bool>) -> Result<ProxyCheckResult> {
        let parsed = parse_proxy(proxy_url)?;
        let sticky = self.runtime.proxy_tls_sticky_path();
        // TLS only for an engine that checks the ShardX proxy roots (an installed one; none counts as older).
        let engine_tls = engine_caps::checks_proxy_roots(&self.runtime.binary_path());
        let probe = probe_proxy(&parsed, proxy_tls, 6000, true, Some(&sticky), engine_tls).await;
        let reach = probe.udp;
        // The geo request goes the way the launch would: over TLS to the proxy when it would.
        let route = if probe.tls { parsed.via_tls(&sticky) } else { parsed.clone() };
        let geo = geo_check_via(Some(&route), "ip-api.com").await?;
        Ok(ProxyCheckResult {
            udp_ms: reach.ms(),
            udp_families: reach.families(),
            udp_error: probe.udp_error,
            udp_public_address: reach.public_address,
            tls: probe.tls_trust.is_some(),
            tls_trust: probe.tls_trust,
            tls_error: probe.tls_error,
            geo,
            would_use_tls: probe.tls,
            would_enable_quic: reach.quic(),
            would_set_webrtc: if reach.webrtc() {
                WebRtcMode::Auto
            } else {
                WebRtcMode::TcpOnly
            },
        })
    }
}

#[cfg(test)]
mod delete_profile_tests {
    //! #176: `delete_profile` after a session removes the profile, or fails.
    use super::*;
    use crate::runtime::profile_dir_tests::{profile, tmp};

    fn sdk(root: &std::path::Path) -> ShardX {
        ShardX::new(ShardXOptions {
            cache_dir: Some(root.join("cache")),
            profiles_dir: Some(root.join("profiles")),
            progress: None,
        })
        .unwrap()
    }

    #[test]
    fn a_saved_profile_and_its_browser_data_go() {
        let t = tmp();
        let sdk = sdk(&t.0);
        let d = profile(&sdk.runtime.profiles_root());
        assert_eq!(sdk.list_saved_profiles().unwrap(), vec!["a".repeat(32)]);
        sdk.delete_profile(&"a".repeat(32)).unwrap();
        assert!(!d.exists());
        assert!(sdk.list_saved_profiles().unwrap().is_empty());
        sdk.delete_profile(&"b".repeat(32)).unwrap(); // unknown: nothing to do
    }

    #[test]
    fn an_id_that_is_not_a_folder_name_is_refused() {
        let t = tmp();
        let sdk = sdk(&t.0);
        let d = profile(&sdk.runtime.profiles_root());
        for bad in ["", ".", "..", "../x", "a/b", "a\\b"] {
            assert!(sdk.delete_profile(bad).is_err(), "{bad:?}");
        }
        assert!(d.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_that_cannot_be_deleted_fails() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let t = tmp();
        let sdk = sdk(&t.0);
        let d = profile(&sdk.runtime.profiles_root());
        fs::set_permissions(d.join("Default").join("Network"), fs::Permissions::from_mode(0o500)).unwrap();
        assert!(sdk.delete_profile(&"a".repeat(32)).is_err());
    }
}
