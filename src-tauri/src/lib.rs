// ShardBrowser Launcher — Tauri backend.

mod profile_icon;
mod platform_version;
mod chrome_languages;
mod api;
mod fingerprints;
mod gpu_caps;
mod launch;
mod mcp_setup;
mod migrate;
mod process;
mod psapi;
mod runtime;
mod settings;
mod store;
mod sync_bus;
mod cdp;
mod requests;
mod db;
mod modguard;
mod runner;
mod schedule;
mod wasm;
mod reset;
mod team;
mod space;
mod ext_updates;
mod launcher_update;
// A live end-to-end check against a real team server and engine, run by hand (macOS, Linux).
#[cfg(all(test, unix))]
mod live_e2e;
// Tabs in automation against a real engine, run by hand.
#[cfg(all(test, feature = "automation"))]
mod live_tabs;

use serde_json::Value;

/// App handle set in `run()` setup; lets the axum API reach a webview window.
static APP_HANDLE: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

pub fn app_handle() -> Option<&'static tauri::AppHandle> {
    APP_HANDLE.get()
}

/// Launcher's own webview window (for monitor queries); None when headless.
pub fn main_window() -> Option<tauri::WebviewWindow> {
    use tauri::Manager;
    let app = APP_HANDLE.get()?;
    app.get_webview_window("main")
        .or_else(|| app.webview_windows().into_values().next())
}

/// Tell any open UI window that the on-disk store changed out-of-band — i.e. a
/// profile/proxy created or removed through the automation API or MCP, which
/// writes straight to disk without the React state ever knowing.  The view
/// listens for `store-changed` and reloads, so the new items appear without an
/// app restart.  `kind` ("profiles" | "proxies" | "automation") is informational; the UI
/// reloads both lists regardless.  No-op when headless (no window).
/// A warning the user has to see — shown as a toast. stderr is not a place a
/// user looks, and a profile silently running on the host's clock is worth an
/// interruption.
pub fn notify_warning(text: impl Into<String>) {
    use tauri::Emitter;
    let text = text.into();
    eprintln!("[launcher] WARNING: {text}");
    if let Some(w) = main_window() {
        let _ = w.emit("launcher-warning", text);
    }
}

/// Any event to every window; nothing when headless.
pub fn notify_event(event: &str, payload: Value) {
    use tauri::Emitter;
    if let Some(app) = app_handle() {
        let _ = app.emit(event, payload);
    }
}

pub fn notify_store_changed(kind: &str) {
    use tauri::Emitter;
    if let Some(w) = main_window() {
        let _ = w.emit("store-changed", kind);
    }
}

// ---- MCP server download ----

/// Download MCP server source into `<dir>/mcp`; user manages registration.
#[tauri::command]
async fn mcp_download(dir: String) -> Result<String, String> {
    mcp_setup::download_mcp(std::path::Path::new(&dir))
        .await
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

// ---- Profiles ----

#[tauri::command]
async fn profile_list() -> Result<Vec<space::profile::ProfileMeta>, String> {
    space::ready().await;
    space::profile::list_all().map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_get(id: String) -> Result<Value, String> {
    space::ready().await;
    let mut stored = space::profile::fetch(&id).await.map_err(|e| e.to_string())?;
    // Backfill gpu_preset_id for legacy profiles by matching webgl.renderer; a locked one has none to match.
    if stored.meta.gpu_preset_id.is_none() && stored.meta.lock.is_none() {
        if let Some(gid) = infer_gpu_preset_id(&stored.config) {
            stored.meta.gpu_preset_id = Some(gid);
            // A team's copy refuses the save: the guess stays in this answer.
            let _ = space::profile::save_raw(&mut stored);
        }
    }
    serde_json::to_value(stored).map_err(|e| e.to_string())
}

/// Read the server's latest settings after an edit conflict in a team.
#[tauri::command]
async fn profile_get_for_edit(id: String, epoch: u64) -> Result<Value, String> {
    let t = ticket(Some(epoch))?;
    let mut stored = space::profile::fetch_current_for_edit(&t, &id).await.map_err(|e| e.to_string())?;
    if stored.meta.gpu_preset_id.is_none() && stored.meta.lock.is_none() {
        stored.meta.gpu_preset_id = infer_gpu_preset_id(&stored.config);
    }
    serde_json::to_value(stored).map_err(|e| e.to_string())
}

/// Recover library fingerprint id by matching webgl.renderer (+ screen if ambiguous).
fn infer_gpu_preset_id(config: &serde_json::Map<String, Value>) -> Option<String> {
    let renderer = config.get("webgl")?.get("renderer")?.as_str()?;
    let scr = config.get("screen");
    let sw = scr.and_then(|s| s.get("width")).and_then(|v| v.as_i64());
    let sh = scr.and_then(|s| s.get("height")).and_then(|v| v.as_i64());

    let entries = fingerprints::list_all().ok()?;
    let mut renderer_match: Option<String> = None;
    for e in &entries {
        let er = e
            .payload
            .get("webgl")
            .and_then(|w| w.get("renderer"))
            .and_then(|v| v.as_str());
        if er != Some(renderer) {
            continue;
        }
        let es = e.payload.get("screen");
        let ew = es.and_then(|s| s.get("width")).and_then(|v| v.as_i64());
        let eh = es.and_then(|s| s.get("height")).and_then(|v| v.as_i64());
        if sw.is_some() && ew == sw && eh == sh {
            return Some(e.id.clone());
        }
        renderer_match.get_or_insert_with(|| e.id.clone());
    }
    renderer_match
}

pub(crate) use platform_version::{randomize_platform_version, settle_platform_version};

/// Realistic (hardware_concurrency, deviceMemory) combos per Mac model id.
fn mac_hw_configs(model: &str) -> Option<&'static [(u32, u32)]> {
    Some(match model {
        "mac-m1-air13" | "mac-m1-mbp13" | "mac-m1-imac24" => &[(8, 8), (8, 16)],
        "mac-m1-pro-mbp14" | "mac-m1-pro-mbp16" => &[(8, 16), (10, 16), (10, 32)],
        "mac-m1-max-mbp14" | "mac-m1-max-mbp16" => &[(10, 32)],
        "mac-m2-air13" | "mac-m2-air15" | "mac-m2-mbp13" => &[(8, 8), (8, 16)],
        "mac-m2-pro-mbp14" | "mac-m2-pro-mbp16" => &[(10, 16), (12, 16), (12, 32)],
        "mac-m2-max-mbp14" | "mac-m2-max-mbp16" => &[(12, 32)],
        "mac-m3-air13" | "mac-m3-air15" | "mac-m3-mbp14" | "mac-m3-imac24" => {
            &[(8, 8), (8, 16)]
        }
        "mac-m3-pro-mbp14" | "mac-m3-pro-mbp16" => &[(11, 16), (12, 16), (12, 32)],
        "mac-m3-max-mbp14" | "mac-m3-max-mbp16" => &[(14, 32), (16, 32)],
        "mac-m4-air13" | "mac-m4-air15" | "mac-m4-mbp14" | "mac-m4-imac24" => {
            &[(10, 16), (10, 32)]
        }
        "mac-m4-pro-mbp14" | "mac-m4-pro-mbp16" => &[(12, 16), (14, 16), (14, 32)],
        "mac-m4-max-mbp14" | "mac-m4-max-mbp16" => &[(14, 32), (16, 32)],
        "mac-m5-mbp14" => &[(10, 16), (10, 32)],
        _ => return None,
    })
}

/// Host logical CPU count (counts SMT threads); fallback 8.
fn host_logical_cores() -> u32 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(8)
}

/// Host physical RAM in GiB, best-effort per OS.
fn host_ram_gb() -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        let bytes: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        return Some((bytes / (1024 * 1024 * 1024)) as u32);
    }
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = s
            .lines()
            .find(|l| l.starts_with("MemTotal:"))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        return Some((kb / (1024 * 1024)) as u32);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // 0x08000000 = CREATE_NO_WINDOW — suppress the brief console flash a GUI
        // app gets when shelling out to a console-subsystem binary.
        let out = std::process::Command::new("wmic")
            .args(["ComputerSystem", "get", "TotalPhysicalMemory"])
            .creation_flags(0x08000000)
            .output()
            .ok()?;
        let txt = String::from_utf8_lossy(&out.stdout);
        let bytes: u64 = txt.lines().filter_map(|l| l.trim().parse::<u64>().ok()).next()?;
        return Some((bytes / (1024 * 1024 * 1024)) as u32);
    }
    #[allow(unreachable_code)]
    None
}

/// Physical RAM rounded to Chrome's {8,16,32} deviceMemory bucket; unknown → 16.
fn host_ram_bucket_gb() -> u32 {
    match host_ram_gb() {
        Some(gb) if gb >= 32 => 32,
        Some(gb) if gb >= 16 => 16,
        Some(_) => 8,
        None => 16,
    }
}

/// Pick (hardware_concurrency, device_memory): Mac → curated table, Win/Linux → host-bracketed.
pub(crate) fn randomize_hardware(payload: &mut serde_json::Map<String, Value>) {
    let model = payload
        .get("_meta")
        .and_then(|m| m.get("gpu_preset_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let platform = payload
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let pick8 = || uuid::Uuid::new_v4().as_bytes()[0] as usize;

    let (cores, mem): (u32, u32) = if let Some(pool) = mac_hw_configs(model) {
        pool[pick8() % pool.len()]
    } else if platform == "Windows" || platform == "Linux" {
        let c = host_logical_cores();
        // Real x86 logical-core counts (SMT + Intel hybrid); bracket host within [C-4, C+2].
        const X86_CORES: [u32; 9] = [4, 6, 8, 12, 16, 20, 24, 28, 32];
        let lo = c.saturating_sub(4);
        let hi = c + 2;
        let cand: Vec<u32> = X86_CORES
            .into_iter()
            .filter(|&n| n >= lo && n <= hi)
            .collect();
        let cores = if cand.is_empty() {
            X86_CORES
                .into_iter()
                .min_by_key(|&n| (n as i64 - c as i64).abs())
                .unwrap()
        } else {
            cand[pick8() % cand.len()]
        };
        // deviceMemory: core-tied floor and host-RAM ceiling.
        let real = host_ram_bucket_gb();
        let floor = if cores >= 12 { 16 } else { 8 };
        let mem_cand: Vec<u32> = [8u32, 16, 32]
            .into_iter()
            .filter(|&m| m >= floor && m <= real)
            .collect();
        let mem = if mem_cand.is_empty() {
            real
        } else {
            mem_cand[pick8() % mem_cand.len()]
        };
        (cores, mem)
    } else {
        return;
    };

    if let Some(nav) = payload.get_mut("navigator").and_then(|v| v.as_object_mut()) {
        nav.insert("hardware_concurrency".into(), Value::from(cores));
        nav.insert("device_memory".into(), Value::from(mem));
    }
}

/// Weighted pick: `table` is (value, weight) with weights summing to 100.
fn pick_weighted<T: Copy>(table: &[(T, u32)]) -> T {
    let roll = u32::from_le_bytes(uuid::Uuid::new_v4().as_bytes()[..4].try_into().unwrap()) % 100;
    let mut acc = 0;
    for &(v, w) in table {
        acc += w;
        if roll < acc {
            return v;
        }
    }
    table[table.len() - 1].0
}

/// Audio rate, uvpa and rtt for a new desktop profile, by the claimed OS (#217); phones keep the template's.
pub(crate) fn randomize_device_claims(payload: &mut serde_json::Map<String, Value>) {
    if space::profile::claims_mobile(payload) {
        return;
    }
    let platform = payload
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let renderer = payload
        .get("webgl")
        .and_then(|w| w.get("unmasked_renderer").or_else(|| w.get("renderer")))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    // Rate of the default output device; uvpa = Windows Hello / Touch ID or iCloud Keychain, none on Linux.
    let (rate, uvpa): (&[(u32, u32)], &[(bool, u32)]) = match platform.as_str() {
        "Windows" => (&[(48000, 76), (44100, 24)], &[(true, 90), (false, 10)]),
        "macOS" if renderer.contains("Apple") => (&[(48000, 60), (44100, 40)], &[(true, 98), (false, 2)]),
        "macOS" => (&[(44100, 75), (48000, 25)], &[(true, 98), (false, 2)]),
        "Linux" => (&[(48000, 80), (44100, 20)], &[(false, 100)]),
        _ => return,
    };
    let obj = |p: &mut serde_json::Map<String, Value>, k: &str| {
        if !p.get(k).is_some_and(Value::is_object) {
            p.insert(k.into(), Value::Object(Default::default()));
        }
    };
    obj(payload, "audio");
    payload["audio"]["sample_rate"] = Value::from(pick_weighted(rate));
    obj(payload, "webauthn");
    payload["webauthn"]["uvpa"] = Value::from(pick_weighted(uvpa));
    // Chrome rounds rtt to 50 ms; broadband reads 50-150.
    if let Some(conn) = payload.get_mut("connection").and_then(|v| v.as_object_mut()) {
        conn.insert("rtt_msec".into(), Value::from(pick_weighted(&[(50u32, 45), (100, 40), (150, 15)])));
    }
}

/// The primary display, else the window's own, read on the main thread: tauri 2.11 reads the
/// GDK monitor on the caller's thread, and Xlib off it aborts the launcher on X11 (#177).
pub fn display_of(window: &tauri::WebviewWindow) -> Option<tauri::Monitor> {
    fn read(w: &tauri::WebviewWindow) -> Option<tauri::Monitor> {
        w.primary_monitor().ok().flatten().or_else(|| w.current_monitor().ok().flatten())
    }
    if std::thread::current().name() == Some("main") {
        return read(window);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let w = window.clone();
    window.run_on_main_thread(move || drop(tx.send(read(&w)))).ok()?;
    rx.recv().ok().flatten()
}

/// Xlib made thread-safe before GTK opens the display, for any X11 use off the main thread (#177).
#[cfg(target_os = "linux")]
pub fn init_x11_threads() {
    // dlopen, not a link: no X11 at all (pure Wayland) just skips it.
    unsafe {
        let lib = libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if lib.is_null() {
            return;
        }
        let f = libc::dlsym(lib, c"XInitThreads".as_ptr());
        if !f.is_null() {
            let init: extern "C" fn() -> std::os::raw::c_int = std::mem::transmute(f);
            init();
        }
    }
}

/// Clamp profile.screen to the real display when it's smaller than the FP claim.
/// A profile keeps the screen it declares while the real display can hold it.
pub fn clamp_screen_to_real_display(
    window: &tauri::WebviewWindow,
    payload: &mut serde_json::Map<String, Value>,
) {
    let Some(monitor) = display_of(window) else {
        eprintln!("[launcher] display: no monitor info — screen clamp skipped");
        return;
    };
    let scale = monitor.scale_factor();
    if scale <= 0.0 {
        eprintln!("[launcher] display: bad scale_factor {scale} — screen clamp skipped");
        return;
    }
    let phys = monitor.size();
    let real_w = (phys.width as f64 / scale).round() as i64;
    let real_h = (phys.height as f64 / scale).round() as i64;
    eprintln!(
        "[launcher] display: name={:?} physical={}x{} scale={} -> logical={}x{}",
        monitor.name(), phys.width, phys.height, scale, real_w, real_h
    );
    clamp_screen_to(payload, real_w, real_h, scale);
}

/// The clamp itself, for a display of `real_w`x`real_h` CSS px at `scale`.
fn clamp_screen_to(payload: &mut serde_json::Map<String, Value>, real_w: i64, real_h: i64, scale: f64) {
    if real_w <= 0 || real_h <= 0 {
        return;
    }
    // A phone keeps the handset's screen: the host monitor on it is a pair no phone reports.
    if space::profile::claims_mobile(payload) {
        eprintln!("[launcher] display: phone profile — keeping its own screen");
        return;
    }

    let Some(scr) = payload.get("screen").and_then(|v| v.as_object()) else {
        eprintln!("[launcher] display: profile has no `screen` block — clamp skipped");
        return;
    };
    let fp_w = scr.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
    let fp_h = scr.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
    eprintln!("[launcher] display: fingerprint screen={fp_w}x{fp_h}");
    if fp_w <= 0 || fp_h <= 0 {
        return;
    }
    // A screen the profile declares is kept whenever the real display can hold
    // it; the clamp exists for the other case, where a window simply cannot be
    // bigger than the monitor it opens on.
    //
    // This used to be the macOS rule only, and Windows/Linux overwrote the
    // declared screen with the host display on every start. That handed every
    // profile on one machine the SAME high-entropy pair — on a 5120x1440
    // monitor, all of them said 5120x1440 — which is the opposite of what a
    // per-profile screen is for, and it ignored what the profile's own API
    // caller had asked for.
    if real_w >= fp_w && real_h >= fp_h {
        eprintln!(
            "[launcher] display: real {real_w}x{real_h} >= fp {fp_w}x{fp_h} — keeping FP screen"
        );
        return;
    }

    // Preserve FP menubar/dock insets for avail_*.
    let fp_avail_w = scr.get("avail_width").and_then(|v| v.as_i64()).unwrap_or(fp_w);
    let fp_avail_h = scr.get("avail_height").and_then(|v| v.as_i64()).unwrap_or(fp_h);
    let chrome_w = (fp_w - fp_avail_w).max(0);
    let chrome_h = (fp_h - fp_avail_h).max(0);
    let avail_w = (real_w - chrome_w).max(1);
    let avail_h = (real_h - chrome_h).max(1);

    if let Some(scr_mut) = payload.get_mut("screen").and_then(|v| v.as_object_mut()) {
        scr_mut.insert("width".into(), Value::from(real_w));
        scr_mut.insert("height".into(), Value::from(real_h));
        scr_mut.insert("avail_width".into(), Value::from(avail_w));
        scr_mut.insert("avail_height".into(), Value::from(avail_h));
        scr_mut.insert("device_pixel_ratio".into(), Value::from(scale));
    }
    // Keep window inside the avail area; a profile with no window block gets one,
    // otherwise the browser falls back to Chromium's own small default size.
    let win_slot = payload
        .entry("window")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if let Some(win) = win_slot.as_object_mut() {
        win.insert("outer_width".into(), Value::from(avail_w));
        win.insert("inner_width".into(), Value::from(avail_w));
        let outer_h = (avail_h - 1).max(1);
        win.insert("outer_height".into(), Value::from(outer_h));
        win.insert("inner_height".into(), Value::from((outer_h - 87).max(1)));
    }
    eprintln!(
        "[launcher] display: CLAMPED screen to real {real_w}x{real_h} \
         (avail {avail_w}x{avail_h}, dpr {scale}) — FP claimed {fp_w}x{fp_h}"
    );
}

/// `epoch` is the space's edition the interface read under: a save asked in
/// another space than the one in use now is refused, nothing written.
#[tauri::command]
async fn profile_save(
    window: tauri::WebviewWindow,
    payload: Value,
    epoch: Option<u64>,
    password: Option<String>,
) -> Result<space::profile::ProfileMeta, String> {
    // UI saves enrich new profiles; the API persists verbatim.
    let t = ticket(epoch)?;
    let (stored, mut opts) = profile_payload(Some(&window), payload, true)?;
    opts.password = password;
    space::profile::save(space::Door("profile_save"), &t, stored, opts).await.map_err(|e| e.to_string())
}

/// Lock a profile under its own password (#127).
#[tauri::command]
async fn profile_protect(id: String, password: String) -> Result<space::profile::ProfileMeta, String> {
    let out = tauri::async_runtime::spawn_blocking(move || space::profile::protect(&id, &password)).await;
    let row = out.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    notify_store_changed("profiles");
    Ok(row)
}

#[tauri::command]
async fn profile_unprotect(id: String, password: String) -> Result<space::profile::ProfileMeta, String> {
    let out = tauri::async_runtime::spawn_blocking(move || space::profile::unprotect(&id, &password)).await;
    let row = out.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    notify_store_changed("profiles");
    Ok(row)
}

#[tauri::command]
async fn profile_change_password(id: String, old_password: String, new_password: String) -> Result<(), String> {
    let out = tauri::async_runtime::spawn_blocking(move || space::profile::change_password(&id, &old_password, &new_password)).await;
    out.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

/// The whole of a protected profile, for its editor; nothing of it is written.
#[tauri::command]
async fn profile_unlock(id: String, password: String) -> Result<Value, String> {
    let out = tauri::async_runtime::spawn_blocking(move || space::profile::unlock(&id, &password)).await;
    let stored = out.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    serde_json::to_value(stored).map_err(|e| e.to_string())
}

/// Enrich a new profile in place: platform_version, hardware, audio/uvpa/rtt, screen clamp.
pub fn enrich_new_config(
    window: Option<&tauri::WebviewWindow>,
    obj: &mut serde_json::Map<String, Value>,
) {
    randomize_platform_version(obj);
    randomize_hardware(obj);
    randomize_device_claims(obj);
    if let Some(w) = window {
        clamp_screen_to_real_display(w, obj);
    }
}

/// A profile payload as a save takes it, enriched when new, with the rev an
/// editor opened it at; one without a rev is an internal caller and passes.
fn profile_payload(
    window: Option<&tauri::WebviewWindow>,
    mut payload: Value,
    enrich: bool,
) -> Result<(space::profile::StoredProfile, space::profile::SaveOpts), String> {
    let meta = payload.get("_meta");
    let is_new = meta.and_then(|m| m.get("id")).and_then(|v| v.as_str()).map(|s| s.is_empty()).unwrap_or(true);
    let sent_rev = meta.and_then(|m| m.get("rev")).and_then(|v| v.as_u64()).filter(|_| !is_new);
    if is_new && enrich {
        if let Some(obj) = payload.as_object_mut() {
            enrich_new_config(window, obj);
        }
    }
    let stored = serde_json::from_value(payload).map_err(|e| e.to_string())?;
    Ok((stored, space::profile::SaveOpts { sent_rev, ..Default::default() }))
}

/// Core of `profile_save` callable without Tauri context; `enrich=false` stores
/// verbatim. It goes to the space of `t`, by the rule of `door`.
pub async fn save_profile_core(
    window: Option<&tauri::WebviewWindow>,
    payload: Value,
    enrich: bool,
    door: space::Door,
    t: &space::Ticket,
) -> anyhow::Result<space::profile::ProfileMeta> {
    let (stored, opts) = profile_payload(window, payload, enrich).map_err(anyhow::Error::msg)?;
    space::profile::save(door, t, stored, opts).await
}

/// The same, to this machine's own files only: a run's profiles and temporary ones.
pub fn save_profile_here(
    window: Option<&tauri::WebviewWindow>,
    payload: Value,
    enrich: bool,
) -> Result<space::profile::ProfileMeta, String> {
    let (stored, opts) = profile_payload(window, payload, enrich)?;
    space::profile::save_here(stored, opts).map_err(|e| e.to_string())
}

/// Into the trash: this machine's for a week, or the team's on its server.
#[tauri::command]
async fn profile_delete(id: String, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::profile::remove(space::Door("profile_delete"), &t, &id).await.map_err(|e| e.to_string())
}

/// The ticket for a write the interface asked under `epoch`.
fn ticket(epoch: Option<u64>) -> Result<space::Ticket, String> {
    space::window_ticket(epoch).map_err(|e| e.to_string())
}

// ---- Automation ----

/// Whether this build has the automation section compiled in. Always present,
/// so the UI can ask before it renders anything.
#[tauri::command]
fn automation_available() -> bool {
    cfg!(feature = "automation")
}

#[tauri::command]
async fn automation_list() -> Result<Vec<space::automation::Project>, String> {
    space::ready().await;
    space::automation::list().map_err(|e| e.to_string())
}

#[tauri::command]
async fn automation_create(name: String, epoch: Option<u64>) -> Result<space::automation::Project, String> {
    let t = ticket(epoch)?;
    space::automation::create(space::Door("automation_create"), &t, &name).await.map_err(|e| e.to_string())
}

/// In a team, a step's secret values stay on this machine and go up blank.
#[tauri::command]
async fn automation_save(project: space::automation::Project, epoch: Option<u64>) -> Result<space::automation::Project, String> {
    let t = ticket(epoch)?;
    space::automation::save(space::Door("automation_save"), &t, project).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn automation_delete(id: String, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::automation::delete(space::Door("automation_delete"), &t, &id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn automation_duplicate(id: String, epoch: Option<u64>) -> Result<space::automation::Project, String> {
    let t = ticket(epoch)?;
    space::automation::duplicate(space::Door("automation_duplicate"), &t, &id).await.map_err(|e| e.to_string())
}

/// The studio's start refusals; the UI reads them back (src/shared/api/automationRefusals.ts).
pub const OPEN_WITHOUT_AUTOMATION: &str = "this profile is open without automation: it has to start again to be driven";
pub const DID_NOT_CLOSE: &str = "the profile's browser did not close: close its window, then start it here again";
pub const NO_DEBUG_PORT: &str = "the browser started, but it did not report its debugging port in time";
pub const DRIVEN_BY_RUN: &str = "a project run is driving this profile: wait for it to finish, or stop it";

/// Starts a profile WITH automation on, and attaches; one running with it already is attached to.
/// `restart` closes one open without it first; without it, that one is refused.
#[tauri::command]
async fn automation_launch(app: tauri::AppHandle, profile_id: String, restart: Option<bool>) -> Result<u32, String> {
    if space::profile::is_protected(&profile_id) {
        return Err(space::profile::NOT_FOR_PROTECTED.into());
    }
    #[cfg(feature = "automation")]
    {
        if migrate::in_progress() {
            return Err("profiles are being moved — try again when that finishes".into());
        }
        let running = process::Tracker::shared().running().into_iter().find(|r| r.profile_id == profile_id);
        if let Some(r) = running.as_ref().filter(|r| r.cdp.is_some()) {
            // A run's session has no live view, and input from here would fight the run.
            if cdp::run_drives(&profile_id) {
                return Err(DRIVEN_BY_RUN.into());
            }
            automation_attach(app, profile_id).await?;
            return Ok(r.pid);
        }
        // CDP cannot be turned on for a live process, so attaching to one opened
        // without it would give a focused window with no frames and no control.
        let without = running.is_some();
        if without {
            if restart != Some(true) {
                return Err(OPEN_WITHOUT_AUTOMATION.into());
            }
            close_for_restart(&profile_id).await?;
        }
        let b = bus().await?;
        let out = start_with_cdp(&profile_id, without, b.port, &b.token).await?;
        // No port: nothing to attach to, and cdp_pass would only say "not running".
        if out.cdp.is_none() {
            return Err(NO_DEBUG_PORT.into());
        }
        automation_attach(app, profile_id).await?;
        return Ok(out.pid);
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = (app, profile_id, restart);
        Err("automation is not compiled into this build".into())
    }
}

/// Closes a profile open without automation, once its passes allow the start after it.
#[cfg(feature = "automation")]
async fn close_for_restart(profile_id: &str) -> Result<(), String> {
    match team::active_team() {
        Some(team) => space::open::passes(&team, profile_id, true).await.map(|_| ()),
        None => space::perm::start(profile_id).and_then(|_| space::perm::cookies(profile_id)).map(|_| ()),
    }
    .map_err(|e| e.to_string())?;
    let tracker = process::Tracker::shared();
    let asked = tracker.kill(profile_id).await.map_err(|e| e.to_string())?;
    // Stop answers once the browser is asked to quit; its entry goes once it has.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while tracker.is_running(profile_id) {
        if !asked || std::time::Instant::now() >= until {
            return Err(DID_NOT_CLOSE.into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    Ok(())
}

/// The start with CDP on; after a restart, a team or synced session still being saved is waited out.
#[cfg(feature = "automation")]
async fn start_with_cdp(profile_id: &str, restarted: bool, port: u16, token: &str) -> Result<launch::LaunchOutcome, String> {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        // (enable_cdp, headless) — the studio needs a visible window with CDP on.
        match launch::launch_profile_synced(profile_id, true, false, None, port, token).await {
            Err(e)
                if restarted
                    && std::time::Instant::now() < until
                    && e.chain().any(|c| c.to_string() == space::open::BUSY) =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            done => return done.map_err(|e| e.to_string()),
        }
    }
}

/// Attaches to a profile already running with CDP on; frames arrive as
/// `automation:frame`. Only bodies are gated — Tauri's command list takes no `#[cfg]`.
#[tauri::command]
async fn automation_attach(app: tauri::AppHandle, profile_id: String) -> Result<(), String> {
    #[cfg(feature = "automation")]
    {
        use tauri::Emitter;
        let info = space::cdp_pass(&profile_id)?;
        let handle = app.clone();
        let nav_handle = app.clone();
        let ev_handle = app.clone();
        let ev_profile = profile_id.clone();
        return cdp::attach_with(
            profile_id,
            info.web_socket_debugger_url,
            move |frame| {
                let _ = handle.emit("automation:frame", frame);
            },
            move |profile_id, url| {
                let _ = nav_handle.emit(
                    "automation:navigated",
                    serde_json::json!({ "profile_id": profile_id, "url": url }),
                );
            },
            // Surface the interceptor's paused-request events to the studio so
            // it can answer them with Traffic.resolve.
            move |method, params| {
                let topic = match method.as_str() {
                    "Traffic.requestPaused" => "automation:traffic-paused",
                    "Traffic.requestObserved" => "automation:traffic-observed",
                    // A tab opened, closed, changed or became current: the list as it is now.
                    "Target.targetCreated" | "Target.targetInfoChanged" | "Target.targetDestroyed"
                    | "Shardx.tabActivated" => {
                        let _ = ev_handle.emit(
                            "automation:tabs",
                            serde_json::json!({
                                "profile_id": ev_profile, "method": method, "params": params,
                                "tabs": cdp::tabs(&ev_profile),
                            }),
                        );
                        return;
                    }
                    _ => return,
                };
                let _ = ev_handle.emit(
                    topic,
                    serde_json::json!({ "profile_id": ev_profile, "params": params }),
                );
            },
        )
        .await
        .map_err(|e| e.to_string());
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = (app, profile_id);
        Err("automation is not compiled into this build".into())
    }
}

#[tauri::command]
fn automation_detach(profile_id: String) {
    #[cfg(feature = "automation")]
    cdp::detach(&profile_id);
    #[cfg(not(feature = "automation"))]
    let _ = profile_id;
}

#[tauri::command]
fn automation_attached(profile_id: String) -> bool {
    #[cfg(feature = "automation")]
    return cdp::is_attached(&profile_id);
    #[cfg(not(feature = "automation"))]
    {
        let _ = profile_id;
        false
    }
}

/// The live profile's open tabs, in the order they opened.
#[tauri::command]
async fn automation_tabs(profile_id: String) -> Result<serde_json::Value, String> {
    #[cfg(feature = "automation")]
    {
        space::cdp_pass(&profile_id)?;
        return Ok(serde_json::to_value(cdp::fresh_tabs(&profile_id).await).unwrap_or_default());
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = profile_id;
        Err("automation is not compiled into this build".into())
    }
}

/// Makes a tab the one the live view shows and steps drive; the tab left keeps its page.
#[tauri::command]
async fn automation_tab_activate(profile_id: String, target_id: String) -> Result<(), String> {
    #[cfg(feature = "automation")]
    {
        space::cdp_pass(&profile_id)?;
        return cdp::activate(&profile_id, &target_id).await.map_err(|e| e.to_string());
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = (profile_id, target_id);
        Err("automation is not compiled into this build".into())
    }
}

/// Opens a tab, blank or at `url`, and makes it current.
#[tauri::command]
async fn automation_tab_open(profile_id: String, url: Option<String>) -> Result<String, String> {
    #[cfg(feature = "automation")]
    {
        space::cdp_pass(&profile_id)?;
        let url = url.filter(|u| !u.trim().is_empty()).unwrap_or_else(|| "about:blank".into());
        return cdp::open_tab(&profile_id, &url).await.map_err(|e| e.to_string());
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = (profile_id, url);
        Err("automation is not compiled into this build".into())
    }
}

/// Closes a tab; closing the current one goes back to the tab current before it.
#[tauri::command]
async fn automation_tab_close(profile_id: String, target_id: String) -> Result<(), String> {
    #[cfg(feature = "automation")]
    {
        space::cdp_pass(&profile_id)?;
        return cdp::close_tab(&profile_id, &target_id).await.map(|_| ()).map_err(|e| e.to_string());
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = (profile_id, target_id);
        Err("automation is not compiled into this build".into())
    }
}

#[tauri::command]
async fn automation_screencast(
    profile_id: String,
    on: bool,
    width: u32,
    height: u32,
) -> Result<(), String> {
    #[cfg(feature = "automation")]
    {
        if on {
            space::cdp_pass(&profile_id)?;
        }
        return if on {
            cdp::start_screencast(&profile_id, width, height).await
        } else {
            cdp::stop_screencast(&profile_id).await
        }
        .map_err(|e| e.to_string());
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = (profile_id, on, width, height);
        Err("automation is not compiled into this build".into())
    }
}

/// What this desktop lets the launcher do with windows: browsers still place
/// themselves over X11/XWayland, but under Wayland our own panels cannot.
#[tauri::command]
fn automation_display() -> serde_json::Value {
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var("WAYLAND_DISPLAY").is_ok()
            || std::env::var("XDG_SESSION_TYPE")
                .map(|v| v.eq_ignore_ascii_case("wayland"))
                .unwrap_or(false);
        // The same condition launch.rs pins --ozone-platform=x11 on.
        let x_display = std::env::var_os("DISPLAY").is_some();
        let browser_placement = !wayland || x_display;
        let panels = !wayland;
        let note = if !browser_placement {
            "This is a Wayland session with no X display for the browser to fall back to, so it \
             runs as a Wayland window: it cannot place itself, arranging browsers does nothing, \
             and the launcher cannot keep the Fleet window above the others either. Install \
             XWayland, or log in with an Xorg session. Recording and running still work — the \
             live view comes over the debugging connection, not off the screen."
        } else if !panels {
            "This is a Wayland session. Browsers still arrange themselves, because they run \
             through XWayland, but the launcher cannot keep its own Fleet window above the \
             others or place it — a Wayland application is not allowed to. Log in with an Xorg \
             session if you need that."
        } else {
            ""
        };
        return serde_json::json!({
            "server": if wayland { "wayland" } else { "x11" },
            "limited": !browser_placement || !panels,
            "note": note,
            "browser_placement": browser_placement,
            "panels": panels,
        });
    }
    #[cfg(not(target_os = "linux"))]
    serde_json::json!({
        "server": "native",
        "limited": false,
        "note": "",
        "browser_placement": true,
        "panels": true,
    })
}

// ---- Modules ----

/// Every TLS/HTTP2 fingerprint the request steps can wear. Read off the
/// library, so it stays right when the library is updated.
#[tauri::command]
fn automation_tls_fingerprints() -> Vec<String> {
    #[cfg(feature = "automation")]
    return requests::fingerprints();
    #[cfg(not(feature = "automation"))]
    Vec::new()
}

#[tauri::command]
fn automation_modules() -> Result<Vec<serde_json::Value>, String> {
    #[cfg(feature = "automation")]
    return wasm::list()
        .map(|v| v.into_iter().filter_map(|m| serde_json::to_value(m).ok()).collect())
        .map_err(|e| e.to_string());
    #[cfg(not(feature = "automation"))]
    Ok(Vec::new())
}

#[tauri::command]
fn automation_module_install(path: String) -> Result<serde_json::Value, String> {
    #[cfg(feature = "automation")]
    return wasm::install(&path)
        .map(|m| serde_json::to_value(m).unwrap_or_default())
        .map_err(|e| e.to_string());
    #[cfg(not(feature = "automation"))]
    {
        let _ = path;
        Err("automation is not compiled into this build".into())
    }
}

#[tauri::command]
fn automation_module_remove(id: String) -> Result<(), String> {
    #[cfg(feature = "automation")]
    return wasm::remove(&id).map_err(|e| e.to_string());
    #[cfg(not(feature = "automation"))]
    {
        let _ = id;
        Ok(())
    }
}


/// What a module asks to be allowed to call, and what it was allowed.
#[tauri::command]
fn automation_module_permissions(id: String) -> Result<serde_json::Value, String> {
    #[cfg(feature = "automation")]
    return Ok(serde_json::json!({
        "asks": wasm::manifest_of(&id),
        "granted": wasm::grant_for(&id),
    }));
    #[cfg(not(feature = "automation"))]
    {
        let _ = id;
        Err("automation is not compiled into this build".into())
    }
}

/// Records what the operator allowed this module to call.
#[tauri::command]
fn automation_module_grant(
    id: String,
    modules: Vec<String>,
    flows: Vec<String>,
) -> Result<serde_json::Value, String> {
    #[cfg(feature = "automation")]
    return wasm::set_grant(&id, modules, flows)
        .map(|g| serde_json::to_value(g).unwrap_or_default())
        .map_err(|e| e.to_string());
    #[cfg(not(feature = "automation"))]
    {
        let _ = (id, modules, flows);
        Err("automation is not compiled into this build".into())
    }
}

#[tauri::command]
fn automation_modules_dir() -> Result<String, String> {
    #[cfg(feature = "automation")]
    return wasm::modules_dir()
        .map(|p| p.to_string_lossy().to_string())
        .map_err(|e| e.to_string());
    #[cfg(not(feature = "automation"))]
    Err("automation is not compiled into this build".into())
}

// ---- Export / import ----

#[tauri::command]
fn automation_export(project_id: String) -> Result<serde_json::Value, String> {
    space::automation::export(&project_id)
        .map(|b| serde_json::to_value(b).unwrap_or_default())
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn automation_import(bundle: serde_json::Value, epoch: Option<u64>) -> Result<space::automation::Project, String> {
    let t = ticket(epoch)?;
    let parsed: space::automation::Bundle =
        serde_json::from_value(bundle).map_err(|e| format!("that is not a project bundle: {e}"))?;
    space::automation::import(space::Door("automation_import"), &t, parsed).await.map_err(|e| e.to_string())
}

/// Starts the project. Answers as soon as the run is under way; progress is
/// read back with `automation_runs` and `automation_run_log`.
#[tauri::command]
async fn automation_run(project_id: String) -> Result<(), String> {
    #[cfg(feature = "automation")]
    {
        return runner::start(&project_id).await.map_err(|e| e.to_string());
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = project_id;
        Err("automation is not compiled into this build".into())
    }
}

#[tauri::command]
fn automation_run_stop(project_id: String) {
    #[cfg(feature = "automation")]
    runner::stop(&project_id);
    #[cfg(not(feature = "automation"))]
    let _ = project_id;
}

/// Every run without its log (the lists and the fleet window); only `rev` while `since` is current.
#[tauri::command]
fn automation_runs(since: Option<u64>) -> serde_json::Value {
    #[cfg(feature = "automation")]
    return serde_json::to_value(runner::fleet(since)).unwrap_or(serde_json::Value::Null);
    #[cfg(not(feature = "automation"))]
    {
        let _ = since;
        serde_json::json!({ "rev": 0, "runs": [] })
    }
}

/// Each scheduled project of the space in use: on this computer or not, its next run, how its last one went.
#[tauri::command]
async fn automation_schedules() -> Result<Vec<schedule::View>, String> {
    space::ready().await;
    let projects = space::automation::list().map_err(|e| e.to_string())?;
    let lasts = schedule::last_runs();
    Ok(schedule::views(&projects, &team::device_id(), &lasts, chrono::Utc::now(), &chrono::Local))
}

/// When a schedule not saved yet would run first, as if saved now; null when it would not.
#[tauri::command]
fn automation_schedule_next(schedule: space::automation::Schedule) -> Option<u64> {
    crate::schedule::preview(schedule)
}

/// A run's log from line `from` on, at most the last `max` lines; null when the project has no run.
#[tauri::command]
fn automation_run_log(project_id: String, seq: u64, from: u64, max: u64) -> Option<serde_json::Value> {
    #[cfg(feature = "automation")]
    return runner::log_since(&project_id, seq, from, max).and_then(|l| serde_json::to_value(l).ok());
    #[cfg(not(feature = "automation"))]
    {
        let _ = (project_id, seq, from, max);
        None
    }
}

/// Opens (or re-focuses) the fleet window: one row per browser in a run.
/// `async` for the same reason as `helper_show` — a webview built on the main
/// thread deadlocks Windows.
#[tauri::command]
async fn automation_fleet_window(app: tauri::AppHandle) {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
    if let Some(w) = app.get_webview_window("fleet") {
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(&app, "fleet", WebviewUrl::App("index.html#/?fleet=1".into()))
        .title("ShardBrowser Fleet")
        .inner_size(460.0, 420.0)
        .min_inner_size(360.0, 240.0)
        .always_on_top(true)
        .build();
    if let Err(e) = built {
        eprintln!("[launcher] fleet window unavailable: {e}");
    }
}

/// Resolves the element under a viewport point, natively. A recorded step stores
/// what this returns, so replay finds the element again at a different window size.
#[tauri::command]
async fn automation_pick(
    profile_id: String,
    x: f64,
    y: f64,
) -> Result<serde_json::Value, String> {
    #[cfg(feature = "automation")]
    {
        space::cdp_pass(&profile_id)?;
        return cdp::pick_element(&profile_id, x, y)
            .await
            .map(|p| serde_json::to_value(p).unwrap_or_default())
            .map_err(|e| e.to_string());
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = (profile_id, x, y);
        Err("automation is not compiled into this build".into())
    }
}

/// One raw CDP call against the attached page. The studio drives every page
/// action through the Motion domain, and this is the only door.
#[tauri::command]
async fn automation_call(
    profile_id: String,
    method: String,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    #[cfg(feature = "automation")]
    {
        space::cdp_pass(&profile_id)?;
        let mut params = params;
        // The TLS setting holds for a proxy swapped in as for one started with.
        if method == "Traffic.setProxy" {
            if let Some(url) = params.get("proxy").and_then(|v| v.as_str()).filter(|u| !u.trim().is_empty()) {
                params["proxy"] = space::proxy::tls::swap_url(url).await.into();
            }
        }
        return cdp::page_call(&profile_id, &method, params)
            .await
            .map_err(|e| e.to_string());
    }
    #[cfg(not(feature = "automation"))]
    {
        let _ = (profile_id, method, params);
        Err("automation is not compiled into this build".into())
    }
}

// ---- Trash ----

#[tauri::command]
fn trash_list() -> Result<Vec<space::trash::TrashEntry>, String> {
    space::trash::list().map_err(|e| e.to_string())
}

#[tauri::command]
fn trash_restore(id: String, epoch: Option<u64>) -> Result<space::profile::ProfileMeta, String> {
    space::trash::restore(&ticket(epoch)?, &id).map_err(|e| e.to_string())
}

#[tauri::command]
fn trash_purge(id: String, epoch: Option<u64>) -> Result<(), String> {
    space::trash::purge(&ticket(epoch)?, &id).map_err(|e| e.to_string())
}

/// Empties the trash for good; returns how many went.
#[tauri::command]
fn trash_empty(epoch: Option<u64>) -> Result<usize, String> {
    let t = ticket(epoch)?;
    let entries = space::trash::list().map_err(|e| e.to_string())?;
    let n = entries.len();
    for e in entries {
        space::trash::purge(&t, &e.id).map_err(|e| e.to_string())?;
    }
    Ok(n)
}

// ---- Extensions ----

#[tauri::command]
async fn extension_list() -> Result<Vec<space::extensions::ExtensionEntry>, String> {
    space::ready().await;
    space::extensions::list().map_err(|e| e.to_string())
}

/// What went in and each file refused with why, so one bad file in a multi-select loses only itself.
#[tauri::command]
async fn extension_import(
    paths: Vec<String>,
    epoch: Option<u64>,
    separate: Option<bool>,
) -> Result<space::extensions::Imported, String> {
    let t = ticket(epoch)?;
    let separate = separate.unwrap_or(false);
    let door = space::Door("extension_import");
    let out = space::extensions::import_each(&paths, |p| {
        let t = &t;
        async move { space::extensions::import_as(door, t, &p, separate).await }
    })
    .await;
    // The space moved under it and nothing went in: the window reads the space again.
    let moved = space::CmdError::SpaceChanged.to_string();
    if out.added.is_empty() && out.refused.iter().any(|r| r.error == moved) {
        return Err(moved);
    }
    Ok(out)
}

/// Import from a Web Store link, a bare extension id, or a direct .crx / .zip
/// URL — the launcher fetches the file itself. `separate`: a copy beside one already there.
#[tauri::command]
async fn extension_import_url(url: String, epoch: Option<u64>, separate: Option<bool>) -> Result<space::extensions::ExtensionEntry, String> {
    let t = ticket(epoch)?;
    space::extensions::import_url_as(space::Door("extension_import_url"), &t, &url, separate.unwrap_or(false))
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn extension_delete(id: String, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::extensions::delete(space::Door("extension_delete"), &t, &id).await.map_err(|e| e.to_string())
}

// ---- Extension updates from the Web Store ----

#[tauri::command]
async fn extension_updates() -> Result<Vec<space::extensions::ExtensionUpdate>, String> {
    space::ready().await;
    space::extensions::updates(ext_updates::engine()).map_err(|e| e.to_string())
}

/// Asks the Web Store now; a check under way is waited for, not repeated.
#[tauri::command]
async fn extension_updates_check(epoch: Option<u64>) -> Result<Vec<space::extensions::ExtensionUpdate>, String> {
    let t = ticket(epoch)?;
    ext_updates::check_now(&t).await
}

/// `confirmed`: what the staged version asked the person about, let in.
#[tauri::command]
async fn extension_update(id: String, epoch: Option<u64>, confirmed: Option<bool>) -> Result<space::extensions::UpdateDone, String> {
    let t = ticket(epoch)?;
    space::extensions::update(space::Door("extension_update"), &t, &id, confirmed.unwrap_or(false), ext_updates::engine())
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn extension_link_source(
    id: String,
    link: String,
    epoch: Option<u64>,
    confirmed: Option<bool>,
) -> Result<space::extensions::LinkDone, String> {
    let t = ticket(epoch)?;
    space::extensions::link_source(space::Door("extension_link_source"), &t, &id, &link, confirmed.unwrap_or(false), ext_updates::engine())
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn extension_update_cancel(id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || space::extensions::cancel_update(&id))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn extension_update_skip(id: String, version: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || space::extensions::skip_update(&id, &version))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

// ---- Bookmarks ----

#[tauri::command]
async fn bookmark_list() -> Result<Vec<space::bookmarks::Bookmark>, String> {
    space::ready().await;
    space::bookmarks::list().map_err(|e| e.to_string())
}

#[tauri::command]
async fn bookmark_save(entry: space::bookmarks::Bookmark, epoch: Option<u64>) -> Result<space::bookmarks::Bookmark, String> {
    let t = ticket(epoch)?;
    space::bookmarks::save(space::Door("bookmark_save"), &t, entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn bookmark_delete(id: String, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::bookmarks::delete(space::Door("bookmark_delete"), &t, &id).await.map_err(|e| e.to_string())
}

/// The page's selection in one call: a few hundred one-by-one calls rewrote the store each time.
#[tauri::command]
async fn bookmark_delete_many(ids: Vec<String>, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::bookmarks::delete_many(space::Door("bookmark_delete_many"), &t, &ids).await.map_err(|e| e.to_string())
}

// ---- Tags ----

#[tauri::command]
async fn tag_list() -> Result<space::tags::TagState, String> {
    space::ready().await;
    space::tags::list().map_err(|e| e.to_string())
}

#[tauri::command]
async fn tag_save(tag: space::tags::Tag, at: Option<usize>, epoch: Option<u64>) -> Result<space::tags::Tag, String> {
    let t = ticket(epoch)?;
    space::tags::save(space::Door("tag_save"), &t, tag, at).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn tag_delete(id: String, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::tags::delete(space::Door("tag_delete"), &t, &id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn tag_assign(by_profile: std::collections::BTreeMap<String, Vec<String>>, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::tags::assign(space::Door("tag_assign"), &t, by_profile).await.map_err(|e| e.to_string())
}

/// The tags the interface kept in its own storage, taken once.
#[tauri::command]
fn tag_import(state: space::tags::TagState, epoch: Option<u64>) -> Result<bool, String> {
    space::tags::import(&ticket(epoch)?, state).map_err(|e| e.to_string())
}

// ---- Folders kept while empty, and their looks ----

// ---- Profile templates (#145) ----

#[tauri::command]
async fn profile_template_list() -> Result<Vec<space::templates::ProfileTemplate>, String> {
    space::ready().await;
    space::templates::list().map_err(|e| e.to_string())
}

/// Adds the template or changes the one with its id; its settings are cut to what a template carries.
#[tauri::command]
async fn profile_template_save(
    template: space::templates::ProfileTemplate,
    epoch: Option<u64>,
) -> Result<space::templates::ProfileTemplate, String> {
    let t = ticket(epoch)?;
    space::templates::save(space::Door("profile_template_save"), &t, template).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_template_delete(id: String, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::templates::delete(space::Door("profile_template_delete"), &t, &id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn folder_list() -> Result<space::folders::FolderState, String> {
    space::ready().await;
    space::folders::list().map_err(|e| e.to_string())
}

#[tauri::command]
async fn folder_add(name: String, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::folders::add(space::Door("folder_add"), &t, &name).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn folder_meta_set(name: String, meta: space::folders::FolderMeta, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::folders::set_meta(space::Door("folder_meta_set"), &t, &name, meta).await.map_err(|e| e.to_string())
}

/// The folders and looks the interface kept in its own storage, taken once.
#[tauri::command]
fn folder_import(state: space::folders::FolderState, epoch: Option<u64>) -> Result<bool, String> {
    space::folders::import(&ticket(epoch)?, state).map_err(|e| e.to_string())
}

// ---- Data root ----

#[derive(serde::Serialize)]
struct DataRootInfo {
    path: String,
    /// False while the data still lives in the config dir.
    custom: bool,
    migrating: bool,
}

#[tauri::command]
fn data_root_get() -> Result<DataRootInfo, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let path = store::data_root().map_err(|e| e.to_string())?;
    Ok(DataRootInfo {
        path: path.display().to_string(),
        custom: s.data_root.is_some(),
        migrating: migrate::in_progress(),
    })
}

/// Progress goes out as `data-migration` events; nothing launches until done.
#[tauri::command]
async fn data_root_migrate(app: tauri::AppHandle, path: String) -> Result<u64, String> {
    if !process::Tracker::shared().running().is_empty() {
        return Err("close every running profile first".into());
    }
    let dst = std::path::PathBuf::from(&path);
    tauri::async_runtime::spawn_blocking(move || migrate::run(&app, &dst))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_bind_proxy(profile_id: String, proxy_id: Option<String>, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::profile::bind_proxy(space::Door("profile_bind_proxy"), &t, &profile_id, proxy_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_clone(id: String, epoch: Option<u64>) -> Result<space::profile::ProfileMeta, String> {
    let t = ticket(epoch)?;
    space::profile::clone_profile(space::Door("profile_clone"), &t, &id).await.map_err(|e| e.to_string())
}

/// Import profiles verbatim under fresh ids; returns the count.
#[tauri::command]
async fn profile_import(payloads: Vec<Value>, epoch: Option<u64>) -> Result<usize, String> {
    let t = ticket(epoch)?;
    let mut n = 0;
    for mut payload in payloads {
        if let Some(obj) = payload.as_object_mut() {
            match obj.get_mut("_meta").and_then(|m| m.as_object_mut()) {
                Some(meta) => {
                    meta.insert("id".into(), Value::String(String::new()));
                }
                None => {
                    obj.insert("_meta".into(), serde_json::json!({ "id": "" }));
                }
            }
        }
        save_profile_core(None, payload, false, space::Door("profile_import"), &t)
            .await
            .map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}

// ---- Clipboard (via tauri-plugin-clipboard-manager; webview navigator.clipboard throws) ----

#[tauri::command]
fn clipboard_write(app: tauri::AppHandle, text: String) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
fn clipboard_read(app: tauri::AppHandle) -> Result<String, String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    // An empty clipboard is an empty string, not a failure.
    //
    // The platform reports "nothing to read" as an error, and every caller
    // then showed whatever the operating system called it — on macOS a bare
    // "unknown error" — where the honest answer is that there was nothing to
    // paste. Each caller says what it wanted and found nothing; this one just
    // stops pretending the clipboard broke.
    match app.clipboard().read_text() {
        Ok(text) => Ok(text),
        Err(_) => Ok(String::new()),
    }
}

#[tauri::command]
fn profile_set_pin(id: String, pinned: bool, epoch: Option<u64>) -> Result<(), String> {
    space::profile::set_pin(&ticket(epoch)?, &id, pinned).map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_set_folder(id: String, folder: String, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::profile::set_folder(space::Door("profile_set_folder"), &t, &id, &folder)
        .await
        .map_err(|e| e.to_string())
}

/// Rename folder (retag profiles); returns count.
#[tauri::command]
async fn folder_rename(old: String, new: String, epoch: Option<u64>) -> Result<usize, String> {
    let t = ticket(epoch)?;
    space::profile::rename_folder(space::Door("folder_rename"), &t, &old, &new)
        .await
        .map_err(|e| e.to_string())
}

/// Delete folder; `delete_profiles` true → remove, false → unfile.
#[tauri::command]
async fn folder_delete(folder: String, delete_profiles: bool, epoch: Option<u64>) -> Result<usize, String> {
    let t = ticket(epoch)?;
    space::profile::delete_folder(space::Door("folder_delete"), &t, &folder, delete_profiles)
        .await
        .map_err(|e| e.to_string())
}

/// Host OS in fingerprint-library vocabulary (macOS/Windows/Linux).
#[tauri::command]
fn host_platform() -> String {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
    .to_string()
}

#[tauri::command]
async fn profile_create_from_template(
    window: tauri::WebviewWindow,
    template_id: String,
    epoch: Option<u64>,
) -> Result<space::profile::ProfileMeta, String> {
    let t = ticket(epoch)?;
    let merged = library_profile(&template_id, host_screen_of(&window))?;
    let door = space::Door("profile_create_from_template");
    save_profile_core(Some(&window), Value::Object(merged), true, door, &t)
        .await
        .map_err(|e| e.to_string())
}

/// The library fingerprint a profile from a template is drawn from: the
/// template's own while this computer has it, else one of its OS at random.
pub fn template_fingerprint(source: &space::templates::Source) -> Result<String, String> {
    let all = fingerprints::list_all().map_err(|e| e.to_string())?;
    let library = source.library.as_deref().map(|id| runtime::retired_successor(id).unwrap_or(id));
    if let Some(id) = library.filter(|id| all.iter().any(|e| e.id == *id)) {
        return Ok(id.to_string());
    }
    if all.is_empty() {
        return Err("the fingerprint library is empty".into());
    }
    let os = match source.os.trim() {
        "" => space::templates::os_of(&host_platform()),
        os => os.to_string(),
    };
    let same: Vec<&fingerprints::LibraryEntry> = all.iter().filter(|e| space::templates::os_of(&e.platform) == os).collect();
    let pool: Vec<&fingerprints::LibraryEntry> = if same.is_empty() { all.iter().collect() } else { same };
    Ok(pool[uuid::Uuid::new_v4().as_bytes()[0] as usize % pool.len()].id.clone())
}

/// A new profile's config from a profile template (#145): a fresh fingerprint
/// from its source, then its settings. Answers the library fingerprint used.
pub fn profile_from_template(
    window: Option<&tauri::WebviewWindow>,
    tpl: &space::templates::ProfileTemplate,
) -> Result<(serde_json::Map<String, Value>, String), String> {
    let fid = template_fingerprint(&tpl.source)?;
    let mut cfg = build_fingerprint_config(window, &fid)?;
    space::templates::apply(&mut cfg, &tpl.settings);
    Ok((cfg, fid))
}

/// Merge library fingerprint into fresh profile map; tz/lang/geo set to "auto" sentinel.
pub fn merge_library_fingerprint(
    template_id: &str,
) -> Result<serde_json::Map<String, Value>, String> {
    let template_id = runtime::retired_successor(template_id).unwrap_or(template_id);
    let entry = fingerprints::get(template_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown fingerprint id: {template_id}"))?;

    let mut merged = serde_json::Map::new();
    merged.insert(
        "_meta".into(),
        serde_json::json!({
            "id": "",
            "proxy_id": null,
            "last_launched_at": null,
            "gpu_preset_id": entry.id,
        }),
    );
    if let Some(o) = entry.payload.as_object() {
        for (k, v) in o {
            if k == "_meta" { continue; }
            merged.insert(k.clone(), v.clone());
        }
    }

    // launch-time resolver fills tz/lang/geo from the bound proxy
    merged.insert("timezone".into(), Value::String("auto".into()));
    if let Some(nav) = merged.get_mut("navigator").and_then(|v| v.as_object_mut()) {
        nav.insert("language".into(), Value::String("auto".into()));
        nav.remove("accept_language");
        nav.remove("languages");
    }
    // Follows the language; the template's own would outrank a language set later (#147).
    merged.insert("icu_locale".into(), Value::Null);
    merged.insert("geolocation".into(), serde_json::json!({ "mode": "auto" }));
    Ok(merged)
}

/// An edit that changes navigator.language takes icu_locale along unless it set that too: the
/// engine reads icu_locale first, so a stale one kept Intl in the old language (#214).
pub fn icu_locale_follows_language(old: &serde_json::Map<String, Value>, new: &mut serde_json::Map<String, Value>) {
    let lang = |c: &serde_json::Map<String, Value>| {
        c.get("navigator").and_then(|n| n.get("language")).and_then(|v| v.as_str()).map(str::to_owned)
    };
    let Some(now) = lang(new) else { return };
    let unset = new.get("icu_locale").is_none_or(|v| v.is_null());
    if lang(old).as_deref() == Some(now.as_str()) || new.get("icu_locale") != old.get("icu_locale") || unset {
        return;
    }
    let follow = if now == "auto" { Value::Null } else { Value::String(now) };
    new.insert("icu_locale".into(), follow);
}

/// Produce uniquified fingerprint config WITHOUT persisting (API get-new-fingerprint).
pub fn build_fingerprint_config(
    window: Option<&tauri::WebviewWindow>,
    template_id: &str,
) -> Result<serde_json::Map<String, Value>, String> {
    // A run has no window of its own: the launcher's main one is asked.
    let host = window.cloned().or_else(main_window).and_then(|w| host_screen_of(&w));
    fingerprint_config_on(window, template_id, host)
}

/// The same with the monitor given (a test has none to ask).
fn fingerprint_config_on(
    window: Option<&tauri::WebviewWindow>,
    template_id: &str,
    host: Option<launch::HostScreen>,
) -> Result<serde_json::Map<String, Value>, String> {
    let mut merged = library_profile(template_id, host)?;
    enrich_new_config(window, &mut merged);
    ensure_default_noise(&mut merged);
    Ok(merged)
}

/// A library fingerprint as a new profile starts from it, outside the profile
/// form: Windows/Linux take this computer's screen `host` (launch::claim_host_screen).
pub fn library_profile(
    template_id: &str,
    host: Option<launch::HostScreen>,
) -> Result<serde_json::Map<String, Value>, String> {
    let mut merged = merge_library_fingerprint(template_id)?;
    launch::claim_host_screen(&mut merged, host);
    space::profile::fit_window_to_screen(&mut merged);
    Ok(merged)
}

/// Add the UI's default noise block (every vector present, disabled, seed 0 —
/// the sentinel `save_raw` fills per-profile) when a config carries none, so
/// API/SDK profiles match UI profiles and get a unique seed instead of none.
pub fn ensure_default_noise(cfg: &mut serde_json::Map<String, Value>) {
    if cfg.contains_key("noise") {
        return;
    }
    cfg.insert(
        "noise".into(),
        serde_json::json!({
            "canvas":       { "enabled": false, "seed": 0 },
            "webgl":        { "enabled": false, "seed": 0, "intensity": 0 },
            "audio":        { "enabled": false, "seed": 0 },
            "client_rects": { "enabled": false, "seed": 0, "max_offset": 0 },
            "sensors":      { "enabled": false, "seed": 0 },
            "fonts":        { "enabled": false, "seed": 0 }
        }),
    );
}

#[derive(serde::Serialize, Debug, PartialEq)]
pub struct PresetEnrichPicks {
    pub hardware_concurrency: u32,
    /// A phone's bucket can be below 1 GB, so not an integer.
    pub device_memory: f64,
    pub platform_version: Option<String>,
}

/// Editor preview: draw a fresh hw + platform_version triple from the same tables save uses.
#[tauri::command]
fn enrich_picks_for_preset(preset_id: String) -> Result<PresetEnrichPicks, String> {
    let entry = fingerprints::get(&preset_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown fingerprint id: {preset_id}"))?;
    picks_for_template(&preset_id, &entry.payload)
}

/// The triple for one library template. A phone keeps its own: the tables are desktop ones (#131).
fn picks_for_template(preset_id: &str, template: &Value) -> Result<PresetEnrichPicks, String> {
    if template.as_object().is_some_and(space::profile::claims_mobile) {
        let num = |k: &str| template.get("navigator").and_then(|n| n.get(k)).and_then(|v| v.as_f64());
        let pv = ["client_hints", "navigator"]
            .iter()
            .filter_map(|k| template.get(*k)?.get("platform_version")?.as_str())
            .find(|v| !v.is_empty())
            .map(String::from);
        return Ok(PresetEnrichPicks {
            hardware_concurrency: num("hardware_concurrency").ok_or("template has no hardware_concurrency")? as u32,
            device_memory: num("device_memory").ok_or("template has no device_memory")?,
            platform_version: pv,
        });
    }
    let platform = template
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("macOS")
        .to_string();
    let mut payload = serde_json::Map::new();
    payload.insert(
        "_meta".into(),
        serde_json::json!({ "gpu_preset_id": preset_id }),
    );
    payload.insert(
        "navigator".into(),
        serde_json::json!({ "platform": platform }),
    );
    // The claimed Apple chip bounds the macOS it can report.
    if let Some(webgl) = template.get("webgl") {
        payload.insert("webgl".into(), webgl.clone());
    }
    // Mirror enrich_new_config order: platform_version first, then hardware.
    randomize_platform_version(&mut payload);
    randomize_hardware(&mut payload);
    let nav = payload
        .get("navigator")
        .and_then(|v| v.as_object())
        .ok_or("internal: navigator missing after randomize")?;
    let cores = nav
        .get("hardware_concurrency")
        .and_then(|v| v.as_u64())
        .ok_or("internal: hardware_concurrency missing")? as u32;
    let mem = nav
        .get("device_memory")
        .and_then(|v| v.as_f64())
        .ok_or("internal: device_memory missing")?;
    let pv = nav
        .get("platform_version")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    Ok(PresetEnrichPicks {
        hardware_concurrency: cores,
        device_memory: mem,
        platform_version: pv,
    })
}

// ---- Fingerprint library ----

#[tauri::command]
fn fingerprint_list() -> Result<Vec<fingerprints::LibraryEntry>, String> {
    fingerprints::list_all().map_err(|e| e.to_string())
}

/// What this machine's GPU can actually do. Cached; `force` re-asks the engine.
/// Slow on the first call — it starts the engine off-screen — so the UI asks once.
#[tauri::command]
async fn gpu_caps(force: bool) -> Result<gpu_caps::HostGlCaps, String> {
    gpu_caps::probe(force).await.map_err(|e| e.to_string())
}

/// Whether the machine can wear each library fingerprint, keyed by id. Kept out of
/// fingerprint_list() so that stays fast; an empty map means "not known", not "all fine".
#[tauri::command]
async fn gpu_caps_compat(
) -> Result<std::collections::HashMap<String, gpu_caps::Compat>, String> {
    let caps = match gpu_caps::probe(false).await {
        Ok(c) => c,
        Err(_) => return Ok(Default::default()),
    };
    let entries = fingerprints::list_all().map_err(|e| e.to_string())?;
    Ok(entries
        .into_iter()
        .map(|e| (e.id, gpu_caps::compat(&e.payload, &caps)))
        .collect())
}

#[tauri::command]
fn fingerprint_get(id: String) -> Result<Option<fingerprints::LibraryEntry>, String> {
    fingerprints::get(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_import(json_text: String, id_hint: Option<String>) -> Result<fingerprints::LibraryEntry, String> {
    fingerprints::import(&json_text, id_hint).map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_delete(id: String) -> Result<(), String> {
    fingerprints::delete(&id).map_err(|e| e.to_string())
}

/// Path to fingerprint library dir (UI "Open library folder").
#[tauri::command]
fn fingerprint_dir() -> Result<String, String> {
    store::fingerprints_dir()
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn read_text_file(path: String) -> Result<String, String> {
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

// ---- Process tracker ----

/// The space in use only; a team profile's CDP address only with Cookies on it.
#[tauri::command]
fn process_list() -> Vec<process::RunningProfile> {
    space::running()
}

#[tauri::command]
async fn process_kill(profile_id: String) -> Result<bool, String> {
    process::Tracker::shared()
        .kill(&profile_id)
        .await
        .map_err(|e| e.to_string())
}

// ---- Proxies ----

#[tauri::command]
async fn proxy_list() -> Result<Vec<space::proxy::ProxyEntry>, String> {
    space::ready().await;
    // Newest-first display order; internal paths still read raw on-disk order.
    let mut list = space::proxy::list().map_err(|e| e.to_string())?;
    list.reverse();
    Ok(list)
}

#[tauri::command]
async fn proxy_save(entry: space::proxy::ProxyEntry, epoch: Option<u64>) -> Result<space::proxy::ProxyEntry, String> {
    let t = ticket(epoch)?;
    space::proxy::upsert(space::Door("proxy_save"), &t, entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_delete(id: String, epoch: Option<u64>) -> Result<(), String> {
    let t = ticket(epoch)?;
    space::proxy::delete(space::Door("proxy_delete"), &t, &id).await.map_err(|e| e.to_string())
}

/// The proxies with a change-IP link (#162).
#[tauri::command]
fn proxy_rotation_ids() -> Vec<String> {
    space::proxy::rotation_ids()
}

#[tauri::command]
fn proxy_rotation_get(id: String) -> Option<String> {
    space::proxy::rotation_get(&id)
}

#[tauri::command]
fn proxy_rotation_set(id: String, url: Option<String>) -> Result<(), String> {
    space::proxy::rotation_set(&id, url.as_deref()).map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_change_ip(id: String, epoch: Option<u64>) -> Result<space::proxy::ChangeIp, String> {
    let t = ticket(epoch)?;
    space::proxy::change_ip(space::Door("proxy_change_ip"), &t, &id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_check(entry: space::proxy::ProxyEntry) -> Result<u128, String> {
    space::proxy::probe(&entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_check_udp(entry: space::proxy::ProxyEntry) -> Result<u128, String> {
    space::proxy::probe_udp(&entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_geo(entry: space::proxy::ProxyEntry, provider: Option<String>) -> Result<space::proxy::GeoInfo, String> {
    space::proxy::geo_check(&entry, provider).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_full_test(entry: space::proxy::ProxyEntry) -> Result<space::proxy::TestSnapshot, String> {
    space::proxy::full_test(&entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_history(id: String) -> Result<Vec<space::proxy::TestSnapshot>, String> {
    space::proxy::history(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_last_test(id: String) -> Option<space::proxy::TestSnapshot> {
    space::proxy::latest_test(&id)
}

#[tauri::command]
async fn proxy_bulk_import(text: String, kind: String, epoch: Option<u64>) -> Result<usize, String> {
    let t = ticket(epoch)?;
    let default_kind = match kind.as_str() {
        "http" => space::proxy::ProxyKind::Http,
        "https" => space::proxy::ProxyKind::Https,
        _ => space::proxy::ProxyKind::Socks5,
    };
    let parsed = space::proxy::parse_bulk(&text, default_kind);
    space::proxy::bulk_save(space::Door("proxy_bulk_import"), &t, parsed).await.map_err(|e| e.to_string())
}

/// Parse bulk-import text without saving (preview list with per-row test).
#[tauri::command]
fn proxy_bulk_parse(text: String, kind: String) -> Vec<space::proxy::ProxyEntry> {
    let default_kind = match kind.as_str() {
        "http" => space::proxy::ProxyKind::Http,
        "https" => space::proxy::ProxyKind::Https,
        _ => space::proxy::ProxyKind::Socks5,
    };
    space::proxy::parse_bulk(&text, default_kind)
}

/// Persist pre-tested proxies (bulk dialog).
#[tauri::command]
async fn proxy_bulk_save(entries: Vec<space::proxy::ProxyEntry>, epoch: Option<u64>) -> Result<usize, String> {
    let t = ticket(epoch)?;
    space::proxy::bulk_save(space::Door("proxy_bulk_save"), &t, entries).await.map_err(|e| e.to_string())
}

// ---- Launcher ----

/// Cancel a launch still on its way (a slow proxy can hold one in Starting):
/// the pending `launch` call returns "launch cancelled" and no browser starts.
#[tauri::command]
fn launch_cancel(profile_id: String) {
    launch::cancel(&profile_id);
}

/// `proxy_tls`: the answer to the TLS question ("tls" | "plain"); none, a proxy that takes both is asked about.
#[tauri::command]
async fn launch(profile_id: String, password: Option<String>, proxy_tls: Option<String>) -> Result<u32, String> {
    // UI launches: no CDP, headed. The bus goes along even with no group so the
    // page helper has somewhere to report.
    if migrate::in_progress() {
        return Err("profiles are being moved — try again when that finishes".into());
    }
    let b = bus().await?;
    let tls = launch::ProxyTls::from_answer(proxy_tls.as_deref());
    launch::launch_profile_unlocked(&profile_id, false, launch::Look::default(), b.port, &b.token, password.as_deref(), tls)
        .await
        .map(|o| o.pid)
        .map_err(|e| e.to_string())
}

// ---- Window synchronisation ----

/// The synchronisation bus, started lazily and shared: the port stays closed
/// for a user who never groups profiles.
static BUS: tokio::sync::OnceCell<std::sync::Arc<sync_bus::Bus>> =
    tokio::sync::OnceCell::const_new();

pub(crate) async fn bus() -> Result<std::sync::Arc<sync_bus::Bus>, String> {
    BUS.get_or_try_init(|| async {
        // Fresh per run: tells a browser this launcher started it rather than
        // anything else on the machine.
        let token = uuid::Uuid::new_v4().simple().to_string();
        sync_bus::Bus::start(token).await.map_err(|e| e.to_string())
    })
    .await
    .cloned()
}

/// The bus if it is up; never starts one.
pub(crate) fn bus_now() -> Option<std::sync::Arc<sync_bus::Bus>> {
    BUS.get().cloned()
}

/// Opens (or re-focuses) the floating control panel for a group. Same bundle,
/// addressed by hash — a 60px strip does not warrant its own vite entry point.
fn open_sync_panel(app: &tauri::AppHandle, group: &str) {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

    if let Some(w) = app.get_webview_window("sync-panel") {
        let _ = w.set_focus();
        return;
    }
    let url = format!("index.html#/?syncPanel={group}");
    let built = WebviewWindowBuilder::new(app, "sync-panel", WebviewUrl::App(url.into()))
        .title("ShardBrowser Sync")
        .inner_size(360.0, 168.0)
        .resizable(true)
        .min_inner_size(280.0, 120.0)
        .resizable(false)
        .always_on_top(true)
        .decorations(false)
        .skip_taskbar(true)
        .build();
    if let Err(e) = built {
        // Not fatal — the group is synchronising, it just has no panel.
        eprintln!("[launcher] sync panel unavailable: {e}");
    }
}

#[tauri::command]
async fn sync_launch(
    app: tauri::AppHandle,
    profile_ids: Vec<String>,
    group: Option<String>,
    proxy_tls: Option<String>,
) -> Result<String, String> {
    if profile_ids.len() < 2 {
        return Err("a group needs at least two profiles".into());
    }
    // A phone profile turns a mirrored mouse press into a touch and a desktop one
    // does not, so refuse a mixed group before anything is launched.
    let mut mobile: Vec<String> = Vec::new();
    let mut desktop: Vec<String> = Vec::new();
    if profile_ids.iter().any(|id| space::profile::is_protected(id)) {
        return Err(space::profile::NOT_FOR_PROTECTED.into());
    }
    for id in &profile_ids {
        let stored = space::profile::load_raw(id).map_err(|e| format!("{id}: {e}"))?;
        let name = stored
            .config
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(id.as_str())
            .to_string();
        if space::profile::claims_mobile(&stored.config) {
            mobile.push(name);
        } else {
            desktop.push(name);
        }
    }
    if !mobile.is_empty() && !desktop.is_empty() {
        return Err(format!(
            "a sync group must be all-mobile or all-desktop — mobile: {}; desktop: {}",
            mobile.join(", "),
            desktop.join(", ")
        ));
    }
    // Phones of one size only: a handset window IS its screen and cannot be resized,
    // and a mirrored press carries a fraction of the viewport, so widths must match.
    if desktop.is_empty() {
        let mut sizes: Vec<(String, String)> = Vec::new();
        for id in &profile_ids {
            let stored = space::profile::load_raw(id).map_err(|e| format!("{id}: {e}"))?;
            let name = stored
                .config
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(id.as_str())
                .to_string();
            let size = match space::profile::claimed_screen(&stored.config) {
                Some((w, h)) => format!("{w}x{h}"),
                None => "unknown".to_string(),
            };
            sizes.push((name, size));
        }
        let distinct: std::collections::BTreeSet<&str> =
            sizes.iter().map(|(_, s)| s.as_str()).collect();
        if distinct.len() > 1 {
            let listed: Vec<String> = sizes
                .iter()
                .map(|(n, s)| format!("{n} ({s})"))
                .collect();
            return Err(format!(
                "a mobile sync group must be all one screen size — {}",
                listed.join(", ")
            ));
        }
    }
    let group = group.unwrap_or_else(|| "fleet".to_string());
    // The TLS question is asked once for the group, before any of it starts.
    let tls = match proxy_tls.as_deref() {
        None if launch::asks_proxy_tls(&profile_ids).await => return Err(launch::PROXY_TLS_ASK.into()),
        None => launch::ProxyTls::Unattended,
        answer => launch::ProxyTls::from_answer(answer),
    };
    let b = bus().await?;

    let mut failed: Vec<String> = Vec::new();
    for id in &profile_ids {
        if let Err(e) = launch::launch_profile_synced_as(
            id, false, false, Some(&group), b.port, &b.token, tls).await {
            failed.push(format!("{id}: {e}"));
        }
    }
    if failed.len() == profile_ids.len() {
        return Err(format!("nothing launched — {}", failed.join("; ")));
    }
    // A partial launch is still a usable group; just say what did not make it.
    if !failed.is_empty() {
        eprintln!("[launcher] sync group '{group}': {} failed — {}",
                  failed.len(), failed.join("; "));
    }
    open_sync_panel(&app, &group);
    Ok(group)
}

#[tauri::command]
async fn sync_status(group: String) -> Result<sync_bus::GroupStatus, String> {
    Ok(bus().await?.status(&group))
}

#[tauri::command]
async fn sync_set_paused(group: String, paused: bool) -> Result<(), String> {
    bus().await?.set_paused(&group, paused);
    Ok(())
}

/// Lays the group's windows out on the primary display's work area — under the
/// menu bar or behind the dock means moving them by hand anyway.
#[tauri::command]
async fn sync_arrange(
    group: String,
    layout: sync_bus::Layout,
) -> Result<(), String> {
    let monitor = main_window()
        .and_then(|w| display_of(&w))
        .ok_or_else(|| "no display".to_string())?;
    let scale = monitor.scale_factor();
    let pos = monitor.position().to_logical::<i32>(scale);
    let size = monitor.size().to_logical::<i32>(scale);
    // Margin for the menu bar; browsers report logical pixels, as SetBounds wants.
    let top = if cfg!(target_os = "macos") { 28 } else { 0 };
    bus().await?.arrange(
        &group,
        layout,
        (pos.x, pos.y + top, size.width, size.height - top),
    );
    Ok(())
}

/// Asks every window in the group to close; the panel goes with them.
#[tauri::command]
async fn sync_stop(group: String) -> Result<(), String> {
    bus().await?.stop(&group);
    Ok(())
}

/// Holds one profile out of the group — a captcha, a different password.
#[tauri::command]
async fn sync_set_excluded(
    group: String,
    profile: String,
    excluded: bool,
) -> Result<(), String> {
    bus().await?.set_excluded(&group, &profile, excluded);
    Ok(())
}

/// Every profile whose current page has something the helper could fill.
#[tauri::command]
async fn helper_profiles() -> Result<Vec<String>, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    if !s.helper_enabled {
        return Ok(Vec::new());
    }
    Ok(bus().await?.helper_profiles(&s.helper_triggers))
}

/// What the helper found in one profile.
#[tauri::command]
async fn helper_fields(profile: String) -> Result<serde_json::Value, String> {
    Ok(bus()
        .await?
        .helper_fields(&profile)
        .unwrap_or(serde_json::Value::Null))
}

/// The operator accepted the offer; nothing fills without this. In a group every
/// member fills with its own person — the command travels, the data does not.
#[tauri::command]
async fn helper_fill(profile: String) -> Result<usize, String> {
    let b = bus().await?;
    match b.group_of(&profile) {
        Some(group) => Ok(b.fill_group(&group)),
        None => {
            b.fill(&profile);
            Ok(1)
        }
    }
}

/// Brings a running profile's browser window to the front.
///
/// The browser raises itself, because on macOS raising another
/// application's window needs an Accessibility grant the operator never
/// gave. The message travels over the same bus the synchroniser uses, so it
/// works whether or not the profile is in a group.
#[tauri::command]
async fn profile_focus_window(profile_id: String) -> Result<(), String> {
    if !process::Tracker::shared().is_running(&profile_id) {
        return Err("profile is not running".into());
    }
    let b = bus().await?;
    if !b.focus(&profile_id) {
        // Started before this launcher, or started without the bus.
        return Err("this profile's browser is not listening — stop it and start it again".into());
    }
    Ok(())
}

/// Opens (or re-focuses) the helper panel for one profile.
fn open_helper_panel(app: &tauri::AppHandle, profile: &str) {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
    if let Some(w) = app.get_webview_window("helper-panel") {
        let _ = w.set_focus();
        return;
    }
    let url = format!("index.html#/?helperPanel={profile}");
    if let Err(e) = WebviewWindowBuilder::new(app, "helper-panel", WebviewUrl::App(url.into()))
        .title("Shard Helper")
        .inner_size(300.0, 150.0)
        .resizable(false)
        .always_on_top(true)
        .decorations(false)
        .skip_taskbar(true)
        // Unfocused: it appears mid-form, and stealing the keyboard then is
        // worse than not appearing.
        .focused(false)
        .build()
    {
        eprintln!("[launcher] helper panel unavailable: {e}");
    }
}

/// `async` is load-bearing. A sync command runs on the main thread, and building
/// a webview there deadlocks on Windows: WebView2 needs the message loop this
/// command is sitting on, so the panel comes up white and the whole launcher
/// stops answering. An async command runs off that thread and the builder hands
/// the work to the loop properly.
#[tauri::command]
async fn helper_show(app: tauri::AppHandle, profile: String) -> Result<(), String> {
    open_helper_panel(&app, &profile);
    Ok(())
}

#[tauri::command]
fn helper_close(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("helper-panel") {
        let _ = w.close();
    }
    Ok(())
}

/// The operator closed the panel themselves — a refusal about this page.
/// `helper_close` is the other case: the page moved on, which silences nothing.
#[tauri::command]
async fn helper_dismiss(app: tauri::AppHandle, profile: String) -> Result<(), String> {
    use tauri::Manager;
    bus().await?.helper_dismiss(&profile);
    if let Some(w) = app.get_webview_window("helper-panel") {
        let _ = w.close();
    }
    Ok(())
}

/// Closes the floating panel; the panel calls it once the group is empty.
#[tauri::command]
fn sync_close_panel(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("sync-panel") {
        let _ = w.close();
    }
    Ok(())
}

// ---- Cookies ----

/// True if profile has a running browser process.
pub fn is_profile_running(profile_id: &str) -> bool {
    process::Tracker::shared()
        .running()
        .iter()
        .any(|r| r.profile_id == profile_id)
}

#[tauri::command]
async fn cookies_export(profile_id: String) -> Result<Vec<space::cookies::Cookie>, String> {
    space::cookies::export_profile(&profile_id).await.map_err(|e| e.to_string())
}

/// Export cookies to a user-picked path; returns count written.
#[tauri::command]
async fn cookies_export_to_file(profile_id: String, path: String) -> Result<usize, String> {
    let cookies = space::cookies::export_profile(&profile_id).await.map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&cookies).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok(cookies.len())
}

#[tauri::command]
async fn cookies_import(profile_id: String, cookies: Vec<space::cookies::Cookie>) -> Result<usize, String> {
    // Running browser would clobber the import on exit.
    if is_profile_running(&profile_id) {
        return Err("stop the profile before importing cookies".into());
    }
    space::cookies::import_profile(&profile_id, cookies).await.map_err(|e| e.to_string())
}

// ---- Settings ----

#[tauri::command]
fn settings_get() -> Result<settings::Settings, String> {
    settings::load().map_err(|e| e.to_string())
}

/// The primary monitor in CSS pixels, so the editor can offer resolutions and
/// refuse the ones this machine cannot actually show. None when there is no
/// monitor to ask (headless), and the editor then offers the full list.
/// What this computer really has, for the profile form's "Real" choice.
///
/// Offered only when the profile claims the same operating system as this
/// one: a Windows profile reporting an Apple GPU's core count, or a mac
/// profile reporting a number no Mac ships, is a worse tell than a rounded
/// guess. Even then it ties every profile on this machine to every other —
/// they all answer alike — which is why it is a choice and not the default.
#[derive(serde::Serialize)]
struct HostHardware {
    os: &'static str,
    cores: u32,
    memory_gb: u32,
}

#[tauri::command]
fn host_hardware() -> HostHardware {
    HostHardware {
        os: if cfg!(target_os = "windows") {
            "Windows"
        } else if cfg!(target_os = "macos") {
            "macOS"
        } else {
            "Linux"
        },
        cores: host_logical_cores(),
        // The bucket, not the raw figure: navigator.deviceMemory is reported
        // in the same steps by every browser, so a raw 12 would be a value no
        // real one returns.
        memory_gb: host_ram_bucket_gb(),
    }
}

#[tauri::command]
fn host_screen(window: tauri::WebviewWindow) -> Option<launch::HostScreen> {
    host_screen_of(&window)
}

/// The primary monitor in CSS px and its scale, as `host_screen` answers the form.
pub fn host_screen_of(window: &tauri::WebviewWindow) -> Option<launch::HostScreen> {
    let monitor = display_of(window)?;
    let scale = monitor.scale_factor();
    if scale <= 0.0 {
        return None;
    }
    let phys = monitor.size();
    let w = (phys.width as f64 / scale).round() as i64;
    let h = (phys.height as f64 / scale).round() as i64;
    (w > 0 && h > 0).then_some((w, h, scale))
}

/// Why the settings file could not be read, for the banner. None = it reads fine.
#[tauri::command]
fn settings_load_error() -> Option<String> {
    settings::load_error()
}

#[tauri::command]
fn settings_save(mut value: settings::Settings) -> Result<(), String> {
    // Saving on top of a file we could not read would write the defaults this
    // form was filled from over whatever the file actually held — the data
    // root among them, which is where every profile lives. The banner says
    // the file was not read; until it is fixed or moved aside, nothing here
    // gets written.
    if let Some(err) = settings::load_error() {
        return Err(format!(
            "Settings were not saved: the file could not be read, so what is on \
             screen are defaults, not your settings. Writing them would lose \
             whatever the file holds — including where your profiles live. Fix \
             or delete it first. ({err})"
        ));
    }
    // Owned by the migration, not the form — which round-trips the whole struct
    // and would reset it while the data sits on another disk.
    if let Ok(cur) = settings::load() {
        value.data_root = cur.data_root;
        if value.api_secret.is_empty() {
            value.api_secret = cur.api_secret;
        }
    }
    settings::save(&value).map_err(|e| e.to_string())?;
    // The helper's switch and kinds are read per answer: the window asks again.
    notify_event(sync_bus::HELPER_CHANGED, Value::Null);
    Ok(())
}

// ---- Automation API ----

/// API connection info: base URL + permanent Bearer JWT (no raw key exposed).
#[tauri::command]
fn api_info() -> Result<Value, String> {
    let s = settings::ensure_secret().map_err(|e| e.to_string())?;
    let token = api::long_lived_token(&s.api_secret)?;
    Ok(serde_json::json!({
        "enabled": s.api_enabled,
        "port": s.api_port,
        "base_url": format!("http://127.0.0.1:{}", s.api_port),
        "token": token,
    }))
}

/// Rotate API secret; live-swap on running server invalidates prior tokens.
#[tauri::command]
fn api_regenerate_token() -> Result<Value, String> {
    let mut s = settings::load().map_err(|e| e.to_string())?;
    s.api_secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    settings::save(&s).map_err(|e| e.to_string())?;
    api::set_secret(&s.api_secret);
    let token = api::long_lived_token(&s.api_secret)?;
    Ok(serde_json::json!({
        "enabled": s.api_enabled,
        "port": s.api_port,
        "base_url": format!("http://127.0.0.1:{}", s.api_port),
        "token": token,
    }))
}

// ---- ProxyShard billing API ----

/// Saved billing-API key (empty string when unset).
#[tauri::command]
fn ps_get_key() -> Result<String, String> {
    psapi::get_key().map_err(|e| e.to_string())
}

#[tauri::command]
fn ps_set_key(key: String) -> Result<(), String> {
    psapi::set_key(key).map_err(|e| e.to_string())
}

/// Account profile (email, active_orders, wallet_balance cents) — also acts
/// as the "is the key valid?" probe.
#[tauri::command]
async fn ps_me() -> Result<Value, String> {
    psapi::call("GET", "/user/api/me", &[], None)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_orders(status: String, offset: Option<i64>, limit: Option<i64>) -> Result<Value, String> {
    let mut q = vec![("status".to_string(), status)];
    if let Some(o) = offset {
        q.push(("offset".into(), o.to_string()));
    }
    if let Some(l) = limit {
        q.push(("limit".into(), l.to_string()));
    }
    psapi::call("GET", "/user/api/orders", &q, None)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_order(id: i64) -> Result<Value, String> {
    psapi::call("GET", &format!("/user/api/orders/{id}"), &[], None)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_active(order_id: i64) -> Result<Value, String> {
    psapi::call(
        "GET",
        "/user/api/proxies/active",
        &[("order_id".into(), order_id.to_string())],
        None,
    )
    .await
    .map_err(|e| e.to_string())
}

/// Pull an order's active proxies into the local proxy list. Returns count added.
#[tauri::command]
async fn ps_import_order(order_id: i64, kind: String, epoch: Option<u64>) -> Result<usize, String> {
    let t = ticket(epoch)?;
    psapi::import_order_proxies(&t, order_id, kind)
        .await
        .map_err(|e| e.to_string())
}

/// The public trial offer. No API key: the one call in this app that asks the
/// site API rather than the billing API.
/// The space the launcher works in, the teams it has joined, and this device's
/// name. No token ever comes back from here.
#[tauri::command]
fn space_state() -> Result<team::SpaceState, String> {
    team::state().map_err(|e| e.to_string())
}

/// Switch the whole launcher to a space, refused while a profile starts or the
/// data moves. A team's lists are read before the answer, for a while at most.
#[tauri::command]
async fn space_set(app: tauri::AppHandle, space: team::Space) -> Result<team::SpaceState, String> {
    use tauri::Emitter;
    let st = space::switch(space).await.map_err(|e| e.to_string())?;
    let _ = app.emit("space-changed", &st.space);
    Ok(st)
}

/// Join a team and move into it; its live channel opens at once.
#[tauri::command]
async fn team_join(app: tauri::AppHandle, server: String, token: String) -> Result<team::SpaceState, String> {
    use tauri::Emitter;
    let st = space::join(&server, &token).await.map_err(|e| e.to_string())?;
    let _ = app.emit("space-changed", &st.space);
    Ok(st)
}

/// Forget a team on this launcher. Its data stays on the team's server.
#[tauri::command]
async fn team_leave(app: tauri::AppHandle, team_id: String) -> Result<team::SpaceState, String> {
    use tauri::Emitter;
    let was = team::active_team();
    // Its profiles open here go back first: once it is left, nothing reaches it.
    space::open::close_team_and_wait(&team_id, space::open::QUIT_WAIT).await;
    team::leave(&team_id).map_err(|e| e.to_string())?;
    space::perm::forget(&team_id);
    space::cache::forget(&team_id);
    space::secrets::forget(&team_id);
    space::live::follow_joined();
    if was.as_deref() == Some(team_id.as_str()) {
        space::settle().await;
    }
    let st = team::state().map_err(|e| e.to_string())?;
    let _ = app.emit("space-changed", &st.space);
    Ok(st)
}

// ---- personal sync: the person's own space on a team server ----

// Async: off the main thread, as each reads files.
#[tauri::command]
async fn sync_state() -> space::sync::SyncState {
    space::sync::state()
}

/// An invite's server and token, or a team joined here.
#[tauri::command]
async fn sync_connect(
    server: Option<String>,
    token: Option<String>,
    team_id: Option<String>,
) -> Result<space::sync::SyncState, String> {
    space::sync::connect(server, token, team_id).await.map_err(|e| e.to_string())
}

/// Local copies always stay; with `remove_from_server`, the server's go first.
#[tauri::command]
async fn sync_disconnect(remove_from_server: bool) -> Result<space::sync::SyncState, String> {
    space::sync::disconnect(remove_from_server).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn sync_set_kinds(kinds: space::sync::Kinds) -> Result<space::sync::SyncState, String> {
    space::sync::set_kinds(kinds).map_err(|e| e.to_string())
}

/// Answered at once as syncing; the end comes as `sync-changed`.
#[tauri::command]
async fn sync_now() -> Result<space::sync::SyncState, String> {
    space::sync::sync_now().await.map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
struct SyncInvite {
    invite: String,
}

#[tauri::command]
async fn sync_invite() -> Result<SyncInvite, String> {
    space::sync::invite().map(|invite| SyncInvite { invite }).map_err(|e| e.to_string())
}

#[tauri::command]
async fn sync_set_device_name(name: String) -> Result<space::sync::SyncState, String> {
    space::sync::set_device_name(&name).map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_sync_set(ids: Vec<String>, on: bool) -> Result<Vec<space::profile::ProfileMeta>, String> {
    space::sync::profile_set(&ids, on).map_err(|e| e.to_string())
}

#[tauri::command]
async fn profile_sync_take(id: String) -> Result<space::profile::ProfileMeta, String> {
    space::sync::profile_take(&id).await.map_err(|e| e.to_string())
}

// ---- the Team page: the admin's commands go with the admin token ----

#[tauri::command]
async fn team_admin_overview(team_id: String) -> Result<space::admin::TeamOverview, String> {
    space::admin::overview(&team_id).await.map_err(|e| e.to_string())
}

/// The invite is shown once: the server's address, "#" and the new token.
#[tauri::command]
async fn team_admin_member_create(team_id: String, name: String) -> Result<space::admin::CreatedMember, String> {
    space::admin::member_create(&team_id, &name).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn team_admin_member_set_active(
    team_id: String,
    member_id: String,
    active: bool,
) -> Result<space::admin::TeamMember, String> {
    space::admin::member_set_active(&team_id, &member_id, active).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn team_admin_member_delete(team_id: String, member_id: String) -> Result<(), String> {
    space::admin::member_delete(&team_id, &member_id).await.map_err(|e| e.to_string())
}

/// A new invite for the member; the old token stops working at once.
#[tauri::command]
async fn team_admin_member_reissue(team_id: String, member_id: String) -> Result<space::admin::CreatedMember, String> {
    space::admin::member_reissue(&team_id, &member_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn team_admin_grants(team_id: String, member_id: String) -> Result<Vec<team_model::Grant>, String> {
    space::admin::grants(&team_id, &member_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn team_admin_set_grants(
    team_id: String,
    member_id: String,
    grants: Vec<team_model::Grant>,
) -> Result<Vec<team_model::Grant>, String> {
    space::admin::set_grants(&team_id, &member_id, &grants).await.map_err(|e| e.to_string())
}

/// The space menu shows the team's name, so it is told too.
#[tauri::command]
async fn team_admin_rename(app: tauri::AppHandle, team_id: String, name: String) -> Result<space::admin::TeamInfo, String> {
    use tauri::Emitter;
    let (team, st) = space::admin::rename(&team_id, &name).await.map_err(|e| e.to_string())?;
    let _ = app.emit("space-changed", &st.space);
    Ok(team)
}

#[tauri::command]
async fn team_admin_folder_create(
    team_id: String,
    name: String,
    color: Option<String>,
) -> Result<space::admin::TeamFolder, String> {
    space::admin::folder_create(&team_id, &name, color.as_deref()).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn team_admin_folder_rename(team_id: String, name: String, next: String) -> Result<space::admin::TeamFolder, String> {
    space::admin::folder_rename(&team_id, &name, &next).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn team_admin_folder_color(team_id: String, name: String, color: String) -> Result<space::admin::TeamFolder, String> {
    space::admin::folder_color(&team_id, &name, &color).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn team_admin_folder_delete(team_id: String, name: String) -> Result<(), String> {
    space::admin::folder_delete(&team_id, &name).await.map_err(|e| e.to_string())
}

/// The team's trash on its server, 30 days: the server judges each row by this launcher's token.
#[tauri::command]
async fn team_trash_list(team_id: String) -> Result<Vec<space::admin::TeamTrashRow>, String> {
    space::admin::trash_list(&team_id).await.map_err(|e| e.to_string())
}

/// `kind` as the row says it; a profile comes back with its session.
#[tauri::command]
async fn team_trash_restore(team_id: String, id: String, kind: String) -> Result<space::admin::TeamRestored, String> {
    space::admin::trash_restore(&team_id, &id, &kind).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn team_trash_purge(team_id: String, id: String, kind: String) -> Result<(), String> {
    space::admin::trash_purge(&team_id, &id, &kind).await.map_err(|e| e.to_string())
}

/// A member's own rules, as the team signed them for this launcher.
#[tauri::command]
async fn team_my_access(team_id: String) -> Result<Vec<team_model::Grant>, String> {
    space::admin::my_access(&team_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_trial_offer() -> Result<Value, String> {
    psapi::trial_offer().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_products() -> Result<Value, String> {
    psapi::call("GET", "/user/api/proxies/products", &[], None)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_available_count() -> Result<Value, String> {
    psapi::call("GET", "/user/api/proxies/available-count", &[], None)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_resi_isps(
    tier: String,
    country: String,
    region: String,
    city: String,
) -> Result<Value, String> {
    // Registered in every configuration — the handler list is one literal and
    // cannot be gated per entry — so say so when the code behind it is absent.
    #[cfg(not(feature = "automation"))]
    {
        let _ = (tier, country, region, city);
        return Err("this build has no ProxyShard support".into());
    }
    #[cfg(feature = "automation")]
    psapi::resi_isps(&tier, &country, &region, &city)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_calculate(
    product: String,
    location: Option<String>,
    cycle: Option<String>,
    quantity: Option<i64>,
    promo_code: Option<String>,
    addons_json: Option<String>,
) -> Result<Value, String> {
    let mut q = vec![("product".to_string(), product)];
    if let Some(v) = location.filter(|s| !s.is_empty()) {
        q.push(("location".into(), v));
    }
    if let Some(v) = cycle.filter(|s| !s.is_empty()) {
        q.push(("cycle".into(), v));
    }
    if let Some(v) = quantity {
        q.push(("quantity".into(), v.to_string()));
    }
    if let Some(v) = promo_code.filter(|s| !s.is_empty()) {
        q.push(("promo_code".into(), v));
    }
    // JSON array of add-ons, e.g. [{"addon_key":"p0f_slots","qty":5}].
    // reqwest URL-encodes the value.
    if let Some(v) = addons_json.filter(|s| !s.is_empty()) {
        q.push(("addons_json".into(), v));
    }
    psapi::call("GET", "/user/api/orders/calculate", &q, None)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_purchase(body: Value) -> Result<Value, String> {
    psapi::call("POST", "/user/api/orders/purchase", &[], Some(body))
        .await
        .map_err(|e| e.to_string())
}

/// Buy extra GB of residential traffic for an order.
#[tauri::command]
async fn ps_add_bandwidth(id: i64, amount: i64, promo_code: Option<String>) -> Result<Value, String> {
    let mut body = serde_json::json!({ "amount": amount });
    if let Some(p) = promo_code.filter(|s| !s.is_empty()) {
        body["promo_code"] = Value::String(p);
    }
    psapi::call(
        "POST",
        &format!("/user/api/orders/{id}/add-bandwidth"),
        &[],
        Some(body),
    )
    .await
    .map_err(|e| e.to_string())
}

/// Account-owner traffic for a residential proxy type ("standart" | "premium").
/// The ProxyShard page's Usage section (`psapi::usage`).
#[tauri::command]
async fn ps_usage(range: String) -> Result<Value, String> {
    psapi::usage(&range).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_profile_traffic(proxy_type: String) -> Result<Value, String> {
    psapi::call(
        "GET",
        "/user/api/proxies/profile",
        &[("proxy_type".into(), proxy_type)],
        None,
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_renew(id: i64) -> Result<Value, String> {
    psapi::call("POST", &format!("/user/api/orders/{id}/renew"), &[], None)
        .await
        .map_err(|e| e.to_string())
}

/// Residential location reference data (for the proxy generator).
#[tauri::command]
async fn ps_countries(proxy_type: String) -> Result<Value, String> {
    psapi::call(
        "GET",
        "/user/api/proxies/countries",
        &[("proxy_type".into(), proxy_type)],
        None,
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_regions(proxy_type: String, country_code: String) -> Result<Value, String> {
    psapi::call(
        "GET",
        "/user/api/proxies/regions",
        &[
            ("proxy_type".into(), proxy_type),
            ("country_code".into(), country_code),
        ],
        None,
    )
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ps_cities(proxy_type: String, country_code: String, region_code: String) -> Result<Value, String> {
    psapi::call(
        "GET",
        "/user/api/proxies/cities",
        &[
            ("proxy_type".into(), proxy_type),
            ("country_code".into(), country_code),
            ("region_code".into(), region_code),
        ],
        None,
    )
    .await
    .map_err(|e| e.to_string())
}

/// Assign OS-fingerprint signatures to proxy IPs (consumes p0f slots).
/// `items` is an array of `{ ip, signature }`.
#[tauri::command]
async fn ps_signature_set(order_id: i64, items: Value) -> Result<Value, String> {
    psapi::call(
        "POST",
        &format!("/user/api/orders/{order_id}/signature/set"),
        &[],
        Some(serde_json::json!({ "items": items })),
    )
    .await
    .map_err(|e| e.to_string())
}

/// Set/clear an order's tag.
#[tauri::command]
async fn ps_set_tag(id: i64, tag: String) -> Result<Value, String> {
    psapi::call(
        "POST",
        &format!("/user/api/orders/{id}/tag"),
        &[],
        Some(serde_json::json!({ "tag": tag })),
    )
    .await
    .map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// Bring the main window back from the tray / minimized state and focus it.
fn show_main_window(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Run as the reaper when the command line says `--reap`; its exit code then.
pub fn reap_if_asked() -> Option<i32> {
    space::reap::from_args(std::env::args_os())
}

pub fn run() {
    with_app_menu(tauri::Builder::default())
        // Must be the first plugin: a second launch focuses the running window.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_menu_event(|app, e| {
            if e.id.as_ref() == "app_quit" {
                quit(app);
            }
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // Mid-reset the window stays: closing it could end the app
                // with the data half moved.
                if reset::active() {
                    api.prevent_close();
                    notify_warning(reset::WAIT);
                    return;
                }
                let to_tray = settings::load().map(|s| s.minimize_to_tray).unwrap_or(true);
                if window.label() == "main" && to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                } else if window.label() == "main" {
                    // Closing it ends the app: the same question as Quit.
                    api.prevent_close();
                    crate::quit(tauri::Manager::app_handle(window));
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            sync_launch,
            sync_status,
            sync_set_paused,
            sync_arrange,
            sync_stop,
            sync_set_excluded,
            sync_close_panel,
            helper_profiles,
            helper_fields,
            helper_fill,
            profile_focus_window,
            helper_show,
            helper_close,
            helper_dismiss,
            profile_list,
            profile_get,
            profile_get_for_edit,
            profile_protect,
            profile_unprotect,
            profile_change_password,
            profile_unlock,
            profile_save,
            profile_delete,
            automation_available,
            automation_list,
            automation_create,
            automation_save,
            automation_delete,
            automation_duplicate,
            automation_launch,
            automation_attach,
            automation_detach,
            automation_attached,
            automation_screencast,
            automation_tabs,
            automation_tab_activate,
            automation_tab_open,
            automation_tab_close,
            automation_call,
            automation_pick,
            automation_run,
            automation_run_stop,
            automation_runs,
            automation_run_log,
            automation_schedules,
            automation_schedule_next,
            automation_fleet_window,
            automation_display,
            automation_tls_fingerprints,
            automation_modules,
            automation_module_install,
            automation_module_remove,
            automation_module_permissions,
            automation_module_grant,
            automation_modules_dir,
            automation_export,
            automation_import,
            trash_list,
            trash_restore,
            trash_purge,
            trash_empty,
            extension_list,
            extension_import,
            extension_import_url,
            extension_delete,
            extension_updates,
            extension_updates_check,
            extension_update,
            extension_link_source,
            extension_update_cancel,
            extension_update_skip,
            bookmark_list,
            bookmark_save,
            bookmark_delete,
            bookmark_delete_many,
            tag_list,
            tag_save,
            tag_delete,
            tag_assign,
            tag_import,
            profile_template_list,
            profile_template_save,
            profile_template_delete,
            folder_list,
            folder_add,
            folder_meta_set,
            folder_import,
            data_root_get,
            data_root_migrate,
            profile_bind_proxy,
            profile_clone,
            profile_import,
            clipboard_write,
            clipboard_read,
            profile_set_pin,
            profile_set_folder,
            folder_rename,
            folder_delete,
            host_platform,
            profile_create_from_template,
            enrich_picks_for_preset,
            fingerprint_list,
            gpu_caps,
            gpu_caps_compat,
            fingerprint_get,
            fingerprint_import,
            fingerprint_delete,
            fingerprint_dir,
            read_text_file,
            process_list,
            process_kill,
            proxy_list,
            proxy_save,
            proxy_delete,
            proxy_rotation_ids,
            proxy_rotation_get,
            proxy_rotation_set,
            proxy_change_ip,
            proxy_check,
            proxy_check_udp,
            proxy_geo,
            proxy_full_test,
            proxy_history,
            proxy_last_test,
            proxy_bulk_import,
            proxy_bulk_parse,
            proxy_bulk_save,
            launch,
            settings_get,
            settings_save,
            settings_load_error,
            host_screen,
            host_hardware,
            api_info,
            api_regenerate_token,
            ps_get_key,
            ps_set_key,
            ps_me,
            ps_orders,
            ps_order,
            ps_active,
            ps_import_order,
            ps_products,
            ps_trial_offer,
            space_state,
            space_set,
            team_join,
            team_leave,
            team_admin_overview,
            team_admin_member_create,
            team_admin_member_set_active,
            team_admin_member_delete,
            team_admin_member_reissue,
            team_admin_grants,
            team_admin_set_grants,
            team_admin_rename,
            team_admin_folder_create,
            team_admin_folder_rename,
            team_admin_folder_color,
            team_admin_folder_delete,
            team_trash_list,
            team_trash_restore,
            team_trash_purge,
            team_my_access,
            sync_state,
            sync_connect,
            sync_disconnect,
            sync_set_kinds,
            sync_now,
            sync_invite,
            sync_set_device_name,
            profile_sync_set,
            profile_sync_take,
            ps_available_count,
            ps_resi_isps,
            ps_calculate,
            ps_purchase,
            ps_add_bandwidth,
            ps_profile_traffic,
            ps_usage,
            ps_renew,
            ps_set_tag,
            ps_countries,
            ps_regions,
            ps_cities,
            ps_signature_set,
            cookies_export,
            cookies_export_to_file,
            cookies_import,
            mcp_download,
            runtime::runtime_status,
            runtime::runtime_install,
            runtime::launcher_update_check,
            launcher_update::launcher_update_offer,
            launcher_update::launcher_update_download,
            launcher_update::launcher_update_apply,
            reset::app_reset_plan,
            reset::app_reset,
            reset::app_reset_backup,
            reset::app_reset_keep_storage,
            reset::app_reset_pending,
            reset::app_reset_undo,
            reset::app_reset_finish,
            reset::app_reset_set_aside,
            reset::app_restart,
            launch_cancel,
            app_quit_asking,
            app_quit_confirmed,
            app_quit_cancelled,
            team_sessions,
        ])
        .setup(|app| {
            let _ = APP_HANDLE.set(app.handle().clone());

            {
                use tauri::menu::{Menu, MenuItem};
                use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
                let show = MenuItem::with_id(app, "tray_show", "Show Launcher", true, None::<&str>)?;
                let quit = MenuItem::with_id(app, "tray_quit", "Quit", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&show, &quit])?;
                if let Some(icon) = app.default_window_icon().cloned() {
                    let builder = TrayIconBuilder::with_id("main").icon(icon);
                    // The macOS menu bar wants a stencil: drawn from the icon's
                    // shape alone, so it is dark on a light bar and light on a
                    // dark one instead of staying purple in both.
                    #[cfg(target_os = "macos")]
                    let builder = builder.icon_as_template(true);
                    builder
                        .tooltip("ShardBrowser Launcher")
                        .menu(&menu)
                        // macOS opens the menu on any click (the tray library keeps it attached),
                        // as menu bar extras do there; elsewhere a left click shows the window.
                        .show_menu_on_left_click(cfg!(target_os = "macos"))
                        .on_menu_event(|app, e| match e.id.as_ref() {
                            "tray_show" => show_main_window(app),
                            "tray_quit" => crate::quit(app),
                            _ => {}
                        })
                        .on_tray_icon_event(|tray, e| {
                            if let TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            } = e
                            {
                                show_main_window(tray.app_handle());
                            }
                        })
                        .build(app)?;
                }
            }

            // Win/Linux: strip native caption since macOS-only titleBarStyle:Overlay leaves it.
            #[cfg(not(target_os = "macos"))]
            {
                use tauri::Manager;
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.set_decorations(false);
                }
            }

            // An engine update the launcher died in the middle of: the previous
            // engine is put back before the window asks for it (#122).
            runtime::recover_at_start();

            // A Delete all data that did not finish (a crash, a forced quit)
            // keeps the app locked, and nothing below writes into its folders:
            // the window opens on "A reset didn’t finish" (undo or finish).
            let reset_pending = reset::check_pending();

            // Point the heavy directories wherever the operator moved them,
            // before anything reads a profile.
            if let Ok(s) = settings::load() {
                if let Some(root) = s.data_root.as_deref().filter(|r| !r.is_empty()) {
                    store::set_data_root(Some(std::path::PathBuf::from(root)));
                }
            }

            if reset_pending {
                return Ok(());
            }

            // Each extension's source, before a profile's Chrome deletes `_metadata/`.
            space::extensions::at_launch();

            // This machine's own profiles' UA + client_hints, moved to the
            // current engine version; a team's are not kept here.
            tauri::async_runtime::spawn(async {
                runtime::ensure_profiles_migrated().await;
            });

            space::live::set_tell(std::sync::Arc::new(|event: &str, payload| notify_event(event, payload)));
            // Team copies a launcher that died left behind: closed, sent back, wiped.
            space::open::sweep();
            // The teams joined: their permissions and live channels.
            space::live::follow_joined();
            // The person's own space, synced in the background.
            space::sync::start();
            // The Web Store asked about linked extensions every 5 h.
            ext_updates::start();
            // Projects due on a schedule, started on this computer.
            #[cfg(feature = "automation")]
            schedule::start();

            // Trash older than its week.
            match space::trash::purge_expired() {
                Ok(n) if n > 0 => eprintln!("[launcher] trash: {n} expired profile(s) removed"),
                Ok(_) => {}
                Err(e) => eprintln!("[launcher] trash sweep failed: {e}"),
            }

            // Clean up temporary profiles from crashed runs.
            for id in space::profile::left_open() {
                eprintln!("[launcher] protected profile {id}: its data was left open by a crash; sealed at its next start");
            }
            match space::profile::purge_temporary() {
                Ok(n) if n > 0 => eprintln!("[launcher] purged {n} stale temporary profile(s)"),
                Ok(_) => {}
                Err(e) => eprintln!("[launcher] temporary purge failed: {e}"),
            }
            // Browser caches deleted profiles left in the OS cache folder.
            tauri::async_runtime::spawn_blocking(|| match store::sweep_orphan_caches() {
                0 => {}
                n => eprintln!("[launcher] removed {n} cache folder(s) of deleted profiles"),
            });

            // API task on the shared tokio runtime.
            match settings::ensure_secret() {
                Ok(s) if s.api_enabled => {
                    let (secret, port) = (s.api_secret.clone(), s.api_port);
                    tauri::async_runtime::spawn(async move {
                        api::serve(secret, port).await;
                    });
                }
                Ok(_) => eprintln!("[launcher] automation API disabled in settings"),
                Err(e) => eprintln!("[launcher] API secret init failed: {e}"),
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // A click on the Dock icon brings back a window closed to the tray (#148).
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                use tauri::Manager;
                let away = app.get_webview_window("main").is_some_and(|w| {
                    !w.is_visible().unwrap_or(false) || w.is_minimized().unwrap_or(false)
                });
                if away {
                    show_main_window(app);
                }
                return;
            }
            // Mid-reset nothing ends the app but its own restart.
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                if reset::active() && code != Some(tauri::RESTART_EXIT_CODE) {
                    api.prevent_exit();
                    notify_warning(reset::WAIT);
                } else if (space::open::any_open() || space::profile::any_unsealed()) && code != Some(tauri::RESTART_EXIT_CODE) {
                    api.prevent_exit();
                    exit_app(app, code.unwrap_or(0));
                }
            }
        });
}

/// Exit, once the team profiles open here are closed, sent back and wiped.
fn exit_app(app: &tauri::AppHandle, code: i32) {
    use std::sync::atomic::Ordering::SeqCst;
    static CLOSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !space::open::any_open() && !space::profile::any_unsealed() {
        app.exit(code);
        return;
    }
    if CLOSING.swap(true, SeqCst) {
        return;
    }
    notify_warning("Saving the team, synced and protected profiles open here before quitting…");
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        space::open::close_all(space::open::QUIT_WAIT).await;
        space::profile::close_unsealed(space::open::QUIT_WAIT).await;
        CLOSING.store(false, SeqCst);
        app.exit(code);
    });
}

/// Quit from the tray, the app menu, or closing the window with the tray off.
/// Refused while Delete all data moves the data (the toast says why), so it
/// never stops half way. Otherwise the window is asked first: nothing saves
/// on its own, so an open editor may hold unsaved changes, and the window
/// answers Save / Don't save / Cancel (`useQuitGuard.ts`).
///
/// The window says it is asking (`app_quit_asking`) at once; one that does
/// not within a few seconds is gone or wedged, and the app exits as it always
/// did. Once it is asking there is no timeout: a person deciding whether to
/// save must not have the app close under the dialog.
fn quit(app: &tauri::AppHandle) {
    use std::sync::atomic::Ordering::SeqCst;
    use tauri::{Emitter, Manager};
    if reset::active() {
        notify_warning(reset::WAIT);
        return;
    }
    let Some(main) = app.get_webview_window("main") else {
        exit_app(app, 0);
        return;
    };
    if QUIT_ASKING.load(SeqCst) {
        return; // already asking: the dialog is up
    }
    let round = QUIT_ROUND.fetch_add(1, SeqCst) + 1;
    show_main_window(app);
    if main.emit("app://quit-requested", ()).is_err() {
        exit_app(app, 0);
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        if QUIT_ROUND.load(SeqCst) == round && !QUIT_ASKING.load(SeqCst) {
            exit_app(&app, 0);
        }
    });
}

/// Which Quit the window last answered for: a late timer from an earlier
/// round must not end the app.
static QUIT_ROUND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The window has the question up.
static QUIT_ASKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[tauri::command]
fn app_quit_asking() {
    QUIT_ASKING.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[tauri::command]
fn app_quit_confirmed(app: tauri::AppHandle) {
    QUIT_ASKING.store(false, std::sync::atomic::Ordering::SeqCst);
    if reset::active() {
        notify_warning(reset::WAIT);
        return;
    }
    exit_app(&app, 0);
}

/// The team profiles open on this device, for the quit dialog to name.
#[tauri::command]
fn team_sessions() -> Vec<space::open::Listed> {
    space::open::listed()
}

#[tauri::command]
fn app_quit_cancelled() {
    QUIT_ASKING.store(false, std::sync::atomic::Ordering::SeqCst);
    // A later Quit is a new round; the timer of this one must not fire.
    QUIT_ROUND.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// macOS: the app menu's Quit (⌘Q) is the launcher's own, so it can refuse
/// mid-reset (the stock item ends the process at once). Elsewhere the window
/// keeps having no menu.
fn with_app_menu(b: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    #[cfg(target_os = "macos")]
    let b = b.menu(app_menu);
    b
}

/// The stock macOS menu with its Quit swapped for one that asks `quit`.
#[cfg(target_os = "macos")]
fn app_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind};
    let menu = Menu::default(app)?;
    if let Some(MenuItemKind::Submenu(first)) = menu.items()?.into_iter().next() {
        if let Some(stock) = first.items()?.last() {
            first.remove(stock)?;
        }
        let label = format!("Quit {}", app.package_info().name);
        first.append(&MenuItem::with_id(app, "app_quit", label, true, Some("CmdOrCtrl+Q"))?)?;
    }
    Ok(menu)
}

#[cfg(test)]
mod language_edit_tests {
    use super::icu_locale_follows_language;
    use serde_json::{json, Map, Value};

    fn m(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    /// #214: es-MX changed to es-ES through the API kept icu_locale es-MX, so Intl said es-419.
    #[test]
    fn a_language_edit_takes_a_stale_icu_locale_along() {
        let old = m(json!({ "icu_locale": "es-MX", "navigator": { "language": "es-MX" } }));
        let mut new = m(json!({ "icu_locale": "es-MX", "navigator": { "language": "es-ES" } }));
        icu_locale_follows_language(&old, &mut new);
        assert_eq!(new["icu_locale"], "es-ES");
        let mut auto = m(json!({ "icu_locale": "es-MX", "navigator": { "language": "auto" } }));
        icu_locale_follows_language(&old, &mut auto);
        assert!(auto["icu_locale"].is_null());
    }

    #[test]
    fn an_edit_that_sets_icu_locale_or_keeps_the_language_is_left_alone() {
        let old = m(json!({ "icu_locale": "es-MX", "navigator": { "language": "es-MX" } }));
        for v in [
            json!({ "icu_locale": "es-AR", "navigator": { "language": "es-ES" } }),
            json!({ "icu_locale": "es-MX", "navigator": { "language": "es-MX" } }),
            json!({ "icu_locale": null, "navigator": { "language": "es-ES" } }),
            json!({ "navigator": { "language": "es-ES" } }),
        ] {
            let mut new = m(v);
            let before = new.clone();
            icu_locale_follows_language(&old, &mut new);
            assert_eq!(new, before);
        }
    }
}

#[cfg(test)]
mod phone_tests {
    use super::{clamp_screen_to, picks_for_template};
    use serde_json::{json, Value};

    const PHONE_UA: &str = "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Mobile Safari/537.36";

    fn phone() -> Value {
        json!({
            "navigator": { "user_agent": PHONE_UA, "platform": "Android", "platform_value": "Linux armv81",
                           "hardware_concurrency": 8, "device_memory": 4.0 },
            "client_hints": { "platform_version": "16.0.0", "mobile": true },
            "screen": { "width": 412, "height": 892, "avail_width": 412, "avail_height": 892, "device_pixel_ratio": 3.5 },
            "window": { "outer_width": 412, "outer_height": 892, "inner_width": 412, "inner_height": 806 },
            "webgl": { "renderer": "ANGLE (Qualcomm, Adreno (TM) 750, OpenGL ES 3.2)" }
        })
    }

    /// #131: a phone taller than the monitor kept the host's screen and pixel ratio.
    #[test]
    fn the_clamp_leaves_a_phone_its_own_screen() {
        let mut p = phone().as_object().cloned().unwrap();
        let before = p.clone();
        clamp_screen_to(&mut p, 1440, 852, 2.0);
        assert_eq!(p, before);
        // A tablet says mobile=false, but its UA still names Android.
        let mut tablet = before.clone();
        tablet["client_hints"]["mobile"] = json!(false);
        tablet["screen"]["height"] = json!(1280);
        let before = tablet.clone();
        clamp_screen_to(&mut tablet, 1440, 852, 2.0);
        assert_eq!(tablet, before);
    }

    #[test]
    fn the_clamp_still_fits_a_desktop_to_a_smaller_monitor() {
        let mut p = json!({
            "navigator": { "user_agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64)", "platform": "Windows" },
            "screen": { "width": 1920, "height": 1080, "avail_width": 1920, "avail_height": 1032, "device_pixel_ratio": 1 }
        }).as_object().cloned().unwrap();
        clamp_screen_to(&mut p, 1440, 900, 2.0);
        assert_eq!((p["screen"]["width"].as_i64(), p["screen"]["avail_height"].as_i64()), (Some(1440), Some(852)));
        assert_eq!(p["window"]["outer_height"].as_i64(), Some(851));
        let before = p.clone();
        clamp_screen_to(&mut p, 2560, 1440, 1.0);
        assert_eq!(p, before, "a display that holds the claim leaves it");
    }

    /// #131: the pick failed on a phone and the form kept the previous OS's version.
    #[test]
    fn a_phone_template_picks_its_own_hardware_and_android_release() {
        let picks = picks_for_template("android-s24", &phone()).unwrap();
        assert_eq!(picks.hardware_concurrency, 8);
        assert_eq!(picks.device_memory, 4.0);
        assert_eq!(picks.platform_version.as_deref(), Some("16.0.0"));
        // A phone with no version of its own leaves it to the template's empty one.
        let mut bare = phone();
        bare["client_hints"].as_object_mut().unwrap().remove("platform_version");
        assert_eq!(picks_for_template("x", &bare).unwrap().platform_version, None);
    }

    #[test]
    fn a_windows_template_still_draws_from_the_desktop_tables() {
        let win = json!({ "navigator": { "platform": "Windows", "user_agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64)" } });
        let picks = picks_for_template("win-x", &win).unwrap();
        let pv = picks.platform_version.unwrap();
        assert!(crate::platform_version::WINDOWS_PLATFORM_VERSIONS.contains(&pv.as_str()), "{pv}");
        assert!([8.0, 16.0, 32.0].contains(&picks.device_memory), "{}", picks.device_memory);
    }
}

#[cfg(test)]
mod device_claims_tests {
    use super::randomize_device_claims;
    use serde_json::{json, Map, Value};

    fn desktop(platform: &str, renderer: &str) -> Map<String, Value> {
        json!({
            "navigator": { "platform": platform, "user_agent": "Mozilla/5.0" },
            "webgl": { "unmasked_renderer": renderer },
            "audio": { "sample_rate": 44100 },
            "webauthn": { "uvpa": true },
            "connection": { "effective_type": "4g", "rtt_msec": 75, "downlink_mbps": 10.0 }
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    /// #217: every desktop profile said 44100 and uvpa true; now both vary by the claimed OS.
    #[test]
    fn a_new_desktop_profile_gets_its_own_audio_rate_uvpa_and_rtt() {
        let mut rates = std::collections::HashSet::new();
        let mut uvpas = std::collections::HashSet::new();
        for _ in 0..400 {
            let mut p = desktop("Windows", "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060)");
            randomize_device_claims(&mut p);
            let rate = p["audio"]["sample_rate"].as_u64().unwrap();
            assert!(rate == 44100 || rate == 48000);
            rates.insert(rate);
            uvpas.insert(p["webauthn"]["uvpa"].as_bool().unwrap());
            assert!([50, 100, 150].contains(&p["connection"]["rtt_msec"].as_u64().unwrap()));
            assert_eq!(p["connection"]["downlink_mbps"], 10.0);
        }
        assert_eq!((rates.len(), uvpas.len()), (2, 2));
        // Chrome on Linux has no platform authenticator.
        for _ in 0..50 {
            let mut p = desktop("Linux", "ANGLE (Intel, Mesa Intel(R) UHD Graphics 630)");
            randomize_device_claims(&mut p);
            assert_eq!(p["webauthn"]["uvpa"], false);
        }
    }

    #[test]
    fn a_phone_keeps_what_its_template_says() {
        let mut p = json!({
            "navigator": { "platform": "Android", "user_agent": "Mozilla/5.0 (Linux; Android 14; K) Mobile" },
            "client_hints": { "mobile": true },
            "audio": { "sample_rate": 48000 },
            "connection": { "type": "cellular4g", "rtt_msec": 250 }
        })
        .as_object()
        .cloned()
        .unwrap();
        let before = p.clone();
        randomize_device_claims(&mut p);
        assert_eq!(p, before);
    }

    #[test]
    fn missing_blocks_are_created() {
        let mut p = json!({ "navigator": { "platform": "macOS" }, "webgl": { "unmasked_renderer": "Apple M3" } })
            .as_object()
            .cloned()
            .unwrap();
        randomize_device_claims(&mut p);
        assert!(p["audio"]["sample_rate"].is_u64());
        assert!(p["webauthn"]["uvpa"].is_boolean());
        assert!(p.get("connection").is_none());
    }
}

#[cfg(test)]
mod command_future_tests {
    use super::*;

    /// Tauri builds an async command's future on the main thread, and Windows gives that thread
    /// 1 MB: 2.1.7's `launch` future was ~225 KB and, with tokio's task cell, overflowed it.
    #[test]
    fn command_futures_stay_small_for_the_main_thread() {
        let p = || space::proxy::parse_single("http://1.2.3.4:8080").unwrap();
        let s = String::new;
        let sizes: Vec<(&str, usize)> = vec![
            ("launch", std::mem::size_of_val(&launch(s(), None, None))),
            ("automation_run", std::mem::size_of_val(&automation_run(s()))),
            ("automation_tab_open", std::mem::size_of_val(&automation_tab_open(s(), None))),
            ("profile_unlock", std::mem::size_of_val(&profile_unlock(s(), s()))),
            ("profile_import", std::mem::size_of_val(&profile_import(vec![], None))),
            ("profile_clone", std::mem::size_of_val(&profile_clone(s(), None))),
            ("extension_import_url", std::mem::size_of_val(&extension_import_url(s(), None, None))),
            ("extension_update", std::mem::size_of_val(&extension_update(s(), None, None))),
            ("gpu_caps", std::mem::size_of_val(&gpu_caps(false))),
            ("proxy_check", std::mem::size_of_val(&proxy_check(p()))),
            ("proxy_check_udp", std::mem::size_of_val(&proxy_check_udp(p()))),
            ("proxy_full_test", std::mem::size_of_val(&proxy_full_test(p()))),
            ("proxy_geo", std::mem::size_of_val(&proxy_geo(p(), None))),
            ("proxy_bulk_import", std::mem::size_of_val(&proxy_bulk_import(s(), s(), None))),
            ("proxy_change_ip", std::mem::size_of_val(&proxy_change_ip(s(), None))),
            ("helper_fill", std::mem::size_of_val(&helper_fill(s()))),
            ("cookies_export", std::mem::size_of_val(&cookies_export(s()))),
            ("process_kill", std::mem::size_of_val(&process_kill(s()))),
            ("profile_focus_window", std::mem::size_of_val(&profile_focus_window(s()))),
            ("mcp_download", std::mem::size_of_val(&mcp_download(s()))),
        ];
        // The starts go through launch_using's box; everything else stays well under a tenth of a stack.
        assert!(sizes[0].1 < 4 * 1024, "launch future is {} bytes", sizes[0].1);
        for (name, size) in &sizes {
            assert!(*size < 64 * 1024, "{name} future is {size} bytes");
        }
    }
}
