//! Managed Xray-core VLESS bridge: resolves or downloads Xray-core and
//! runs refcounted local SOCKS5 tunnels (`127.0.0.1:<port>`, TCP + UDP) for
//! `ProxyKind::Vless` entries.

use crate::space::proxy::{ProxyEntry, ProxyKind, VlessConfig};
use crate::{settings, store};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

const XRAY_RELEASE_API: &str = "https://api.github.com/repos/XTLS/Xray-core/releases/latest";
const XRAY_FALLBACK_TAG: &str = "v26.11.9";

#[cfg(target_os = "windows")]
const XRAY_BIN_NAME: &str = "xray.exe";
#[cfg(not(target_os = "windows"))]
const XRAY_BIN_NAME: &str = "xray";

#[derive(Debug, Clone, Serialize)]
pub struct VlessStatus {
    pub installed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

fn xray_install_dir() -> Result<PathBuf> {
    Ok(store::local_root()?.join("xray"))
}

fn cached_xray_path() -> Result<PathBuf> {
    Ok(xray_install_dir()?.join(XRAY_BIN_NAME))
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Resolve an already-present Xray binary (Settings override -> local cache -> PATH).
pub fn resolve_existing_xray() -> Option<PathBuf> {
    if let Ok(Some(configured)) = settings::load().map(|s| s.xray_path) {
        let trimmed = configured.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Ok(cached) = cached_xray_path() {
        if cached.is_file() {
            return Some(cached);
        }
    }
    find_in_path(XRAY_BIN_NAME)
}

fn read_xray_version(bin: &Path) -> Option<String> {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?.trim();
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
}

pub fn status() -> VlessStatus {
    match resolve_existing_xray() {
        Some(path) => {
            let version = read_xray_version(&path);
            VlessStatus {
                installed: true,
                path: Some(path.display().to_string()),
                version,
            }
        }
        None => VlessStatus {
            installed: false,
            path: None,
            version: None,
        },
    }
}

fn host_asset_name() -> Result<&'static str> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return Ok("Xray-windows-64.zip");
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    return Ok("Xray-windows-arm64-v8a.zip");
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    return Ok("Xray-macos-64.zip");
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Ok("Xray-macos-arm64-v8a.zip");
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return Ok("Xray-linux-64.zip");
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return Ok("Xray-linux-arm64-v8a.zip");
    #[allow(unreachable_code)]
    Err(anyhow::anyhow!(
        "VLESS Xray-core auto-download is not supported on this OS/architecture; set xray_path in Settings"
    ))
}

async fn resolve_download_url(client: &reqwest::Client, asset_name: &str) -> String {
    if let Ok(resp) = client
        .get(XRAY_RELEASE_API)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(json) = resp.json::<Value>().await {
                if let Some(assets) = json.get("assets").and_then(|v| v.as_array()) {
                    for asset in assets {
                        let name = asset.get("name").and_then(|v| v.as_str());
                        let url = asset.get("browser_download_url").and_then(|v| v.as_str());
                        if name == Some(asset_name) {
                            if let Some(url) = url {
                                return url.to_string();
                            }
                        }
                    }
                }
                if let Some(tag) = json.get("tag_name").and_then(|v| v.as_str()) {
                    return format!(
                        "https://github.com/XTLS/Xray-core/releases/download/{tag}/{asset_name}"
                    );
                }
            }
        }
    }
    format!(
        "https://github.com/XTLS/Xray-core/releases/download/{XRAY_FALLBACK_TAG}/{asset_name}"
    )
}

fn extract_xray_from_zip(zip_bytes: &[u8], dest: &Path) -> Result<()> {
    let reader = std::io::Cursor::new(zip_bytes);
    let mut archive = zip::ZipArchive::new(reader).context("open Xray-core zip archive")?;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        if file.is_dir() {
            continue;
        }
        let name = file.name();
        let file_name = Path::new(name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if file_name.eq_ignore_ascii_case(XRAY_BIN_NAME) {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let staging = dest.with_extension("incoming");
            let _ = std::fs::remove_file(&staging);
            {
                let mut out = std::fs::File::create(&staging)
                    .with_context(|| format!("create {}", staging.display()))?;
                let mut buf = [0u8; 64 * 1024];
                loop {
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n])?;
                }
                out.sync_all()?;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755))?;
            }
            if dest.exists() {
                let _ = std::fs::remove_file(dest);
            }
            std::fs::rename(&staging, dest)
                .with_context(|| format!("install Xray-core to {}", dest.display()))?;
            return Ok(());
        }
    }
    bail!("Xray-core archive did not contain {XRAY_BIN_NAME}")
}

/// Ensure Xray-core is installed locally, downloading it from GitHub Releases if absent.
pub async fn ensure_xray_binary() -> Result<PathBuf> {
    if let Some(existing) = resolve_existing_xray() {
        return Ok(existing);
    }

    static DOWNLOAD_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    let _guard = DOWNLOAD_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;

    if let Some(existing) = resolve_existing_xray() {
        return Ok(existing);
    }

    let asset_name = host_asset_name()?;
    let dest = cached_xray_path()?;
    let client = reqwest::Client::builder()
        .user_agent("ShardBrowser")
        .no_proxy()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(180))
        .build()?;

    let url = resolve_download_url(&client, asset_name).await;
    eprintln!("[vless] downloading Xray-core from {url}");
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("download Xray-core from {url}"))?
        .error_for_status()
        .with_context(|| format!("Xray-core release download failed ({url})"))?;
    let bytes = resp.bytes().await.context("read Xray-core download stream")?;
    let dest_clone = dest.clone();
    tokio::task::spawn_blocking(move || extract_xray_from_zip(&bytes, &dest_clone))
        .await
        .context("extract Xray-core task panicked")??;
    eprintln!("[vless] Xray-core installed at {}", dest.display());
    Ok(dest)
}

fn split_alpn(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Build an isolated Xray-core JSON configuration that exposes a local SOCKS5
/// listener (TCP + UDP) forwarding exclusively through the VLESS outbound.
/// No `freedom`/direct outbound is defined so traffic cannot leak direct.
pub fn build_xray_config(entry: &ProxyEntry, listen_port: u16) -> Result<Value> {
    if !matches!(entry.kind, ProxyKind::Vless) {
        bail!("expected a VLESS proxy entry");
    }
    let host = entry.host.trim();
    if host.is_empty() {
        bail!("VLESS proxy host is empty");
    }
    if entry.port == 0 {
        bail!("VLESS proxy port must be > 0");
    }
    let uuid = entry.username.trim();
    if uuid.is_empty() {
        bail!("VLESS proxy UUID is empty");
    }

    let cfg = entry.vless.clone().unwrap_or_default().normalized();

    if cfg.security == "reality" {
        if cfg.public_key.is_empty() {
            bail!("VLESS REALITY proxy requires a public key (pbk)");
        }
        if cfg.sni.is_empty() {
            bail!("VLESS REALITY proxy requires an SNI (sni)");
        }
    }

    let mut user = json!({
        "id": uuid,
        "encryption": if cfg.encryption.is_empty() { "none" } else { cfg.encryption.as_str() },
    });
    if !cfg.flow.is_empty() {
        user["flow"] = json!(cfg.flow);
    }

    let network = if cfg.network.is_empty() {
        "tcp"
    } else {
        cfg.network.as_str()
    };
    let security = if cfg.security.is_empty() {
        "none"
    } else {
        cfg.security.as_str()
    };

    let mut stream = serde_json::Map::new();
    stream.insert("network".into(), json!(network));
    stream.insert("security".into(), json!(security));

    match security {
        "none" => {}
        "tls" => {
            let mut tls = serde_json::Map::new();
            let sni = if !cfg.sni.is_empty() {
                cfg.sni.as_str()
            } else if !cfg.host_header.is_empty() {
                cfg.host_header.as_str()
            } else {
                host
            };
            tls.insert("serverName".into(), json!(sni));
            // Xray-core 26+ removed `tlsSettings.allowInsecure` (fatal startup error);
            // keep `allow_insecure` in the proxy entry for share-link round-trips only.
            if !cfg.fingerprint.is_empty() {
                tls.insert("fingerprint".into(), json!(cfg.fingerprint));
            }
            let alpn = split_alpn(&cfg.alpn);
            if !alpn.is_empty() {
                tls.insert("alpn".into(), json!(alpn));
            }
            stream.insert("tlsSettings".into(), Value::Object(tls));
        }
        "reality" => {
            let fp = if cfg.fingerprint.is_empty() {
                "chrome"
            } else {
                cfg.fingerprint.as_str()
            };
            let spx = if cfg.spider_x.is_empty() {
                "/"
            } else {
                cfg.spider_x.as_str()
            };
            let mut reality = serde_json::Map::new();
            reality.insert("serverName".into(), json!(cfg.sni));
            reality.insert("fingerprint".into(), json!(fp));
            reality.insert("publicKey".into(), json!(cfg.public_key));
            reality.insert("shortId".into(), json!(cfg.short_id));
            reality.insert("spiderX".into(), json!(spx));
            if !cfg.pqv.is_empty() {
                reality.insert("mldsa65Verify".into(), json!(cfg.pqv));
            }
            stream.insert("realitySettings".into(), Value::Object(reality));
        }
        other => bail!("unsupported VLESS security `{other}`"),
    }

    match network {
        "tcp" | "raw" => {
            if cfg.header_type == "http" {
                let mut req = serde_json::Map::new();
                if !cfg.path.is_empty() {
                    req.insert("path".into(), json!([cfg.path]));
                }
                if !cfg.host_header.is_empty() {
                    req.insert(
                        "headers".into(),
                        json!({ "Host": [cfg.host_header] }),
                    );
                }
                stream.insert(
                    "tcpSettings".into(),
                    json!({
                        "header": {
                            "type": "http",
                            "request": Value::Object(req),
                        }
                    }),
                );
            }
        }
        "ws" => {
            let mut ws = serde_json::Map::new();
            if !cfg.path.is_empty() {
                ws.insert("path".into(), json!(cfg.path));
            }
            if !cfg.host_header.is_empty() {
                ws.insert("host".into(), json!(cfg.host_header));
            }
            stream.insert("wsSettings".into(), Value::Object(ws));
        }
        "grpc" => {
            let mut grpc = serde_json::Map::new();
            if !cfg.service_name.is_empty() {
                grpc.insert("serviceName".into(), json!(cfg.service_name));
            }
            if !cfg.authority.is_empty() {
                grpc.insert("authority".into(), json!(cfg.authority));
            }
            if cfg.mode == "multi" {
                grpc.insert("multiMode".into(), json!(true));
            }
            stream.insert("grpcSettings".into(), Value::Object(grpc));
        }
        "xhttp" | "splithttp" => {
            let mut xhttp = serde_json::Map::new();
            if !cfg.path.is_empty() {
                xhttp.insert("path".into(), json!(cfg.path));
            }
            if !cfg.host_header.is_empty() {
                xhttp.insert("host".into(), json!(cfg.host_header));
            }
            if !cfg.mode.is_empty() {
                xhttp.insert("mode".into(), json!(cfg.mode));
            }
            if !cfg.extra.is_empty() {
                let extra_val: Value = serde_json::from_str(&cfg.extra)
                    .context("VLESS xhttp `extra` must be valid JSON")?;
                xhttp.insert("extra".into(), extra_val);
            }
            stream.insert("xhttpSettings".into(), Value::Object(xhttp));
        }
        "httpupgrade" => {
            let mut hu = serde_json::Map::new();
            if !cfg.path.is_empty() {
                hu.insert("path".into(), json!(cfg.path));
            }
            if !cfg.host_header.is_empty() {
                hu.insert("host".into(), json!(cfg.host_header));
            }
            stream.insert("httpupgradeSettings".into(), Value::Object(hu));
        }
        "kcp" => {
            let mut kcp = serde_json::Map::new();
            let header_type = if cfg.header_type.is_empty() {
                "none"
            } else {
                cfg.header_type.as_str()
            };
            kcp.insert("header".into(), json!({ "type": header_type }));
            if !cfg.seed.is_empty() {
                kcp.insert("seed".into(), json!(cfg.seed));
            }
            stream.insert("kcpSettings".into(), Value::Object(kcp));
        }
        "http" | "h2" => {
            let mut http = serde_json::Map::new();
            if !cfg.path.is_empty() {
                http.insert("path".into(), json!(cfg.path));
            }
            if !cfg.host_header.is_empty() {
                http.insert("host".into(), json!([cfg.host_header]));
            }
            stream.insert("httpSettings".into(), Value::Object(http));
        }
        other => bail!("unsupported VLESS transport network `{other}`"),
    }

    Ok(json!({
        "log": {
            "loglevel": "warning"
        },
        "inbounds": [
            {
                "tag": "socks-in",
                "listen": "127.0.0.1",
                "port": listen_port,
                "protocol": "socks",
                "settings": {
                    "auth": "noauth",
                    "udp": true,
                    "ip": "127.0.0.1"
                }
            }
        ],
        "outbounds": [
            {
                "tag": "proxy",
                "protocol": "vless",
                "settings": {
                    "vnext": [
                        {
                            "address": host,
                            "port": entry.port,
                            "users": [user]
                        }
                    ]
                },
                "streamSettings": Value::Object(stream)
            }
        ]
    }))
}

#[derive(Serialize)]
struct CanonicalKey<'a> {
    host: &'a str,
    port: u16,
    uuid: &'a str,
    vless: VlessConfig,
}

fn canonical_key(entry: &ProxyEntry) -> String {
    let key = CanonicalKey {
        host: entry.host.trim(),
        port: entry.port,
        uuid: entry.username.trim(),
        vless: entry.vless.clone().unwrap_or_default().normalized(),
    };
    serde_json::to_string(&key).unwrap_or_else(|_| format!("{}:{}:{}", key.host, key.port, key.uuid))
}

struct TunnelEntry {
    addr: SocketAddr,
    pid: u32,
    refs: Arc<AtomicUsize>,
    stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
    dead: Arc<std::sync::atomic::AtomicBool>,
}

struct RegistryInner {
    tunnels: Mutex<HashMap<String, TunnelEntry>>,
    create_lock: tokio::sync::Mutex<()>,
}

impl RegistryInner {
    fn new() -> Self {
        Self {
            tunnels: Mutex::new(HashMap::new()),
            create_lock: tokio::sync::Mutex::new(()),
        }
    }

    fn force_kill_pid(pid: u32) {
        if pid == 0 {
            return;
        }
        #[cfg(unix)]
        {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/T", "/PID", &pid.to_string()])
                .creation_flags(0x08000000)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    fn shutdown_all(&self) {
        let entries: Vec<TunnelEntry> = {
            let mut g = self.tunnels.lock().unwrap_or_else(|e| e.into_inner());
            g.drain().map(|(_, v)| v).collect()
        };
        for mut entry in entries {
            if let Some(tx) = entry.stop_tx.take() {
                let _ = tx.send(());
            }
            Self::force_kill_pid(entry.pid);
        }
    }
}

/// Manages refcounted local Xray-core SOCKS5 bridges for VLESS proxies.
pub struct VlessManager {
    inner: Arc<RegistryInner>,
}

impl VlessManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RegistryInner::new()),
        }
    }

    pub fn shared() -> &'static VlessManager {
        static INSTANCE: OnceLock<VlessManager> = OnceLock::new();
        INSTANCE.get_or_init(VlessManager::new)
    }

    pub async fn acquire(&self, entry: &ProxyEntry) -> Result<VlessLease> {
        let bin = ensure_xray_binary().await?;
        self.acquire_with_binary(entry, &bin).await
    }

    pub async fn acquire_with_binary(&self, entry: &ProxyEntry, xray_bin: &Path) -> Result<VlessLease> {
        if !matches!(entry.kind, ProxyKind::Vless) {
            bail!("VlessManager::acquire called for non-VLESS proxy");
        }
        let key = canonical_key(entry);
        let _creating = self.inner.create_lock.lock().await;

        {
            let mut g = self.inner.tunnels.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = g.get(&key) {
                if !existing.dead.load(Ordering::SeqCst) {
                    existing.refs.fetch_add(1, Ordering::SeqCst);
                    return Ok(VlessLease {
                        inner: Arc::clone(&self.inner),
                        key,
                        addr: existing.addr,
                        refs: Arc::clone(&existing.refs),
                    });
                }
                g.remove(&key);
            }
        }

        let mut last_err = None;
        for attempt in 0..3 {
            let listener = std::net::TcpListener::bind("127.0.0.1:0")
                .context("bind ephemeral port for local VLESS bridge")?;
            let addr = listener.local_addr()?;
            let port = addr.port();
            drop(listener);

            match spawn_tunnel(entry, xray_bin, addr, port).await {
                Ok(tunnel) => {
                    let refs = Arc::clone(&tunnel.refs);
                    let mut g = self.inner.tunnels.lock().unwrap_or_else(|e| e.into_inner());
                    g.insert(key.clone(), tunnel);
                    return Ok(VlessLease {
                        inner: Arc::clone(&self.inner),
                        key,
                        addr,
                        refs,
                    });
                }
                Err(e) => {
                    eprintln!("[vless] start attempt {} on port {port} failed: {e:#}", attempt + 1);
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("failed to start local VLESS bridge")))
    }

    pub fn shutdown_all(&self) {
        self.inner.shutdown_all();
    }

    #[cfg(test)]
    fn active_count(&self) -> usize {
        self.inner.tunnels.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

fn drain_pipe<R: tokio::io::AsyncRead + Unpin + Send + 'static>(pipe: Option<R>, into: &Arc<Mutex<String>>) {
    let Some(mut reader) = pipe else { return };
    let buf = Arc::clone(into);
    tokio::spawn(async move {
        let mut chunk = [0u8; 512];
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let s = String::from_utf8_lossy(&chunk[..n]);
                    let mut g = buf.lock().unwrap_or_else(|e| e.into_inner());
                    if g.len() < 4096 {
                        let avail = 4096 - g.len();
                        let snippet: String = s.chars().take(avail).collect();
                        g.push_str(&snippet);
                    }
                }
            }
        }
    });
}

async fn spawn_tunnel(
    entry: &ProxyEntry,
    xray_bin: &Path,
    addr: SocketAddr,
    port: u16,
) -> Result<TunnelEntry> {
    let config = build_xray_config(entry, port)?;
    let config_bytes = serde_json::to_vec(&config)?;

    let mut cmd = Command::new(xray_bin);
    cmd.args(["run", "-c", "stdin:"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let (mut child, tie) = crate::process::spawn_tied(cmd)
        .await
        .with_context(|| format!("spawn Xray-core ({})", xray_bin.display()))?;
    let pid = child.id().unwrap_or(0);

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&config_bytes)
            .await
            .context("write config to Xray-core stdin")?;
        let _ = stdin.shutdown().await;
    }

    let stderr_buf = Arc::new(Mutex::new(String::new()));
    drain_pipe(child.stdout.take(), &stderr_buf);
    drain_pipe(child.stderr.take(), &stderr_buf);

    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let dead = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dead_flag = Arc::clone(&dead);

    tokio::spawn(async move {
        let _tie = tie;
        tokio::select! {
            _ = child.wait() => {}
            _ = &mut stop_rx => {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
        dead_flag.store(true, Ordering::SeqCst);
    });

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if dead.load(Ordering::SeqCst) {
            let err_text = stderr_buf
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .trim()
                .to_string();
            if err_text.is_empty() {
                bail!("Xray-core exited before opening local SOCKS5 port {port}");
            }
            bail!("Xray-core failed: {err_text}");
        }
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = stop_tx.send(());
            let err_text = stderr_buf
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .trim()
                .to_string();
            if err_text.is_empty() {
                bail!("Xray-core did not open local SOCKS5 port {port} in time");
            }
            bail!("Xray-core timed out: {err_text}");
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    Ok(TunnelEntry {
        addr,
        pid,
        refs: Arc::new(AtomicUsize::new(1)),
        stop_tx: Some(stop_tx),
        dead,
    })
}

/// Active lease on a refcounted local Xray-core SOCKS5 bridge.
/// Dropping the last lease terminates the underlying Xray-core process.
pub struct VlessLease {
    inner: Arc<RegistryInner>,
    key: String,
    addr: SocketAddr,
    refs: Arc<AtomicUsize>,
}

impl VlessLease {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn proxy_server_arg(&self) -> String {
        format!("socks5://{}", self.addr)
    }

    pub fn local_socks5(&self) -> ProxyEntry {
        ProxyEntry {
            id: String::new(),
            name: format!("vless-bridge-{}", self.addr.port()),
            kind: ProxyKind::Socks5,
            host: self.addr.ip().to_string(),
            port: self.addr.port(),
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
            vless: None,
        }
    }
}

impl Drop for VlessLease {
    fn drop(&mut self) {
        let prev = self.refs.fetch_sub(1, Ordering::SeqCst);
        if prev != 1 {
            return;
        }
        let mut removed = None;
        if let Ok(mut g) = self.inner.tunnels.lock() {
            if let Some(cur) = g.get(&self.key) {
                if cur.refs.load(Ordering::SeqCst) == 0 && Arc::ptr_eq(&cur.refs, &self.refs) {
                    removed = g.remove(&self.key);
                }
            }
        }
        if let Some(mut entry) = removed {
            if let Some(tx) = entry.stop_tx.take() {
                let _ = tx.send(());
            }
        }
    }
}

pub async fn acquire(entry: &ProxyEntry) -> Result<VlessLease> {
    VlessManager::shared().acquire(entry).await
}

pub fn shutdown_all() {
    VlessManager::shared().shutdown_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::proxy::parse_single;

    #[test]
    fn builds_reality_config_with_no_direct_outbound() {
        let entry = parse_single(
            "vless://11111111-2222-3333-4444-555555555555@198.51.100.10:443?security=reality&encryption=none&pbk=abc123PUBKEY&headerType=none&fp=chrome&type=tcp&flow=xtls-rprx-vision&sni=www.cloudflare.com&sid=a1b2&spx=%2F#EU-REALITY",
        )
        .expect("parses");
        let cfg = build_xray_config(&entry, 10808).unwrap();

        assert_eq!(cfg["inbounds"][0]["protocol"], "socks");
        assert_eq!(cfg["inbounds"][0]["listen"], "127.0.0.1");
        assert_eq!(cfg["inbounds"][0]["port"], 10808);
        assert_eq!(cfg["inbounds"][0]["settings"]["udp"], true);

        let outbounds = cfg["outbounds"].as_array().unwrap();
        assert_eq!(outbounds.len(), 1, "must not contain a freedom/direct fallback outbound");
        assert_eq!(outbounds[0]["protocol"], "vless");
        assert_eq!(outbounds[0]["settings"]["vnext"][0]["address"], "198.51.100.10");
        assert_eq!(outbounds[0]["settings"]["vnext"][0]["port"], 443);
        assert_eq!(
            outbounds[0]["settings"]["vnext"][0]["users"][0]["id"],
            "11111111-2222-3333-4444-555555555555"
        );
        assert_eq!(
            outbounds[0]["settings"]["vnext"][0]["users"][0]["flow"],
            "xtls-rprx-vision"
        );
        assert_eq!(outbounds[0]["streamSettings"]["network"], "tcp");
        assert_eq!(outbounds[0]["streamSettings"]["security"], "reality");
        assert_eq!(
            outbounds[0]["streamSettings"]["realitySettings"]["publicKey"],
            "abc123PUBKEY"
        );
        assert_eq!(
            outbounds[0]["streamSettings"]["realitySettings"]["serverName"],
            "www.cloudflare.com"
        );
        assert_eq!(
            outbounds[0]["streamSettings"]["realitySettings"]["shortId"],
            "a1b2"
        );
        assert_eq!(
            outbounds[0]["streamSettings"]["realitySettings"]["fingerprint"],
            "chrome"
        );
    }

    #[test]
    fn builds_ws_xhttp_grpc_and_httpupgrade_configs() {
        let ws = parse_single(
            "vless://11111111-2222-3333-4444-555555555555@ws.example.com:443?type=ws&security=tls&sni=ws.example.com&host=cdn.example.com&path=%2Fws%3Fed%3D2048&alpn=h2,http/1.1&allowInsecure=1#WS",
        )
        .unwrap();
        let ws_cfg = build_xray_config(&ws, 10809).unwrap();
        assert_eq!(ws_cfg["outbounds"][0]["streamSettings"]["network"], "ws");
        assert_eq!(ws_cfg["outbounds"][0]["streamSettings"]["wsSettings"]["path"], "/ws?ed=2048");
        assert_eq!(ws_cfg["outbounds"][0]["streamSettings"]["wsSettings"]["host"], "cdn.example.com");
        assert!(ws_cfg["outbounds"][0]["streamSettings"]["tlsSettings"].get("allowInsecure").is_none());
        assert_eq!(
            ws_cfg["outbounds"][0]["streamSettings"]["tlsSettings"]["alpn"],
            json!(["h2", "http/1.1"])
        );

        let xhttp = parse_single(
            "vless://11111111-2222-3333-4444-555555555555@x.example.com:443?type=xhttp&security=reality&sni=apple.com&pbk=pub&mode=packet-up&path=%2Fxhttp&host=x.example.com#XHTTP",
        )
        .unwrap();
        let xhttp_cfg = build_xray_config(&xhttp, 10810).unwrap();
        assert_eq!(xhttp_cfg["outbounds"][0]["streamSettings"]["network"], "xhttp");
        assert_eq!(
            xhttp_cfg["outbounds"][0]["streamSettings"]["xhttpSettings"]["mode"],
            "packet-up"
        );
        assert_eq!(
            xhttp_cfg["outbounds"][0]["streamSettings"]["xhttpSettings"]["path"],
            "/xhttp"
        );

        let grpc = parse_single(
            "vless://11111111-2222-3333-4444-555555555555@g.example.com:443?type=grpc&security=tls&sni=g.example.com&serviceName=tunSvc&mode=multi#gRPC",
        )
        .unwrap();
        let grpc_cfg = build_xray_config(&grpc, 10811).unwrap();
        assert_eq!(
            grpc_cfg["outbounds"][0]["streamSettings"]["grpcSettings"]["serviceName"],
            "tunSvc"
        );
        assert_eq!(
            grpc_cfg["outbounds"][0]["streamSettings"]["grpcSettings"]["multiMode"],
            true
        );

        let hu = parse_single(
            "vless://11111111-2222-3333-4444-555555555555@h.example.com:443?type=httpupgrade&security=tls&sni=h.example.com&path=%2Fup#HU",
        )
        .unwrap();
        let hu_cfg = build_xray_config(&hu, 10812).unwrap();
        assert_eq!(
            hu_cfg["outbounds"][0]["streamSettings"]["httpupgradeSettings"]["path"],
            "/up"
        );
    }

    #[test]
    fn rejects_invalid_reality_and_missing_uuid() {
        let mut entry = parse_single(
            "vless://11111111-2222-3333-4444-555555555555@198.51.100.10:443?security=reality&sni=example.com",
        )
        .unwrap();
        assert!(build_xray_config(&entry, 10808).is_err(), "missing pbk");

        entry.vless.as_mut().unwrap().public_key = "pbk".into();
        entry.vless.as_mut().unwrap().sni.clear();
        assert!(build_xray_config(&entry, 10808).is_err(), "missing sni");

        entry.vless.as_mut().unwrap().sni = "example.com".into();
        entry.username.clear();
        assert!(build_xray_config(&entry, 10808).is_err(), "missing uuid");
    }

    #[test]
    fn canonical_key_ignores_display_name_and_normalizes_defaults() {
        let a = parse_single(
            "vless://11111111-2222-3333-4444-555555555555@198.51.100.10:443?type=raw&security=none#One",
        )
        .unwrap();
        let b = parse_single(
            "vless://11111111-2222-3333-4444-555555555555@198.51.100.10:443?type=tcp&encryption=none#Two",
        )
        .unwrap();
        assert_eq!(canonical_key(&a), canonical_key(&b));
    }

    #[tokio::test]
    #[ignore = "downloads Xray-core from GitHub Releases and tests live VLESS TCP+UDP tunnels"]
    async fn live_xray_vless_tcp_and_udp_roundtrip() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, UdpSocket};

        let _root = crate::store::test_root("vless-live");
        let bin = ensure_xray_binary().await.expect("ensure Xray-core");
        assert!(bin.is_file(), "xray binary exists at {}", bin.display());

        // 1. Validate generated JSON schemas across major VLESS modes via `xray run -test -c stdin:`.
        let samples = [
            "vless://11111111-2222-3333-4444-555555555555@198.51.100.10:443?security=reality&encryption=none&pbk=mA1-2b3C4d5E6f7G8h9I0j1K2l3M4n5O6p7Q8r9S0tU&fp=chrome&type=tcp&flow=xtls-rprx-vision&sni=www.cloudflare.com&sid=a1b2&spx=%2F",
            "vless://11111111-2222-3333-4444-555555555555@198.51.100.10:443?type=ws&security=tls&sni=ws.example.com&host=cdn.example.com&path=%2Fws&alpn=h2,http/1.1&allowInsecure=1",
            "vless://11111111-2222-3333-4444-555555555555@198.51.100.10:443?type=grpc&security=tls&sni=g.example.com&serviceName=tunSvc&mode=multi",
            "vless://11111111-2222-3333-4444-555555555555@198.51.100.10:443?type=xhttp&security=reality&sni=www.apple.com&pbk=mA1-2b3C4d5E6f7G8h9I0j1K2l3M4n5O6p7Q8r9S0tU&mode=auto&path=%2Fxhttp",
            "vless://11111111-2222-3333-4444-555555555555@198.51.100.10:443?type=httpupgrade&security=tls&sni=h.example.com&path=%2Fup",
            "vless://11111111-2222-3333-4444-555555555555@127.0.0.1:10086?type=tcp&security=none&encryption=none",
        ];
        for sample in samples {
            let entry = parse_single(sample).expect("parses sample");
            let cfg = build_xray_config(&entry, 18999).expect("builds config");
            let mut cmd = std::process::Command::new(&bin);
            cmd.args(["run", "-test", "-c", "stdin:"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = cmd.spawn().expect("spawn xray -test");
            child
                .stdin
                .take()
                .unwrap()
                .write_all(&serde_json::to_vec(&cfg).unwrap())
                .unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "xray -test failed for {sample}:\nstdout={}\nstderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }

        // 2. Spin up local HTTP target server and local UDP echo/STUN server.
        let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_port = http_listener.local_addr().unwrap().port();
        let http_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = http_listener.accept().await else { break };
                tokio::spawn(async move {
                    let mut req_buf = [0u8; 1024];
                    let _ = sock.read(&mut req_buf).await;
                    let body = r#"{"ip":"198.51.100.77","country_code":"NL","city":"Amsterdam"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let udp_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let udp_port = udp_sock.local_addr().unwrap().port();
        let udp_task = tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            loop {
                let Ok((n, peer)) = udp_sock.recv_from(&mut buf).await else { break };
                let mut reply = b"PONG:".to_vec();
                reply.extend_from_slice(&buf[..n]);
                let _ = udp_sock.send_to(&reply, peer).await;
            }
        });

        // 3. Start a real Xray VLESS server inbound on localhost.
        let srv_probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let srv_port = srv_probe.local_addr().unwrap().port();
        drop(srv_probe);

        let uuid = "11111111-2222-3333-4444-555555555555";
        let server_cfg = json!({
            "log": { "loglevel": "warning" },
            "inbounds": [
                {
                    "listen": "127.0.0.1",
                    "port": srv_port,
                    "protocol": "vless",
                    "settings": {
                        "clients": [{ "id": uuid }],
                        "decryption": "none"
                    },
                    "streamSettings": {
                        "network": "tcp",
                        "security": "none"
                    }
                }
            ],
            "outbounds": [
                {
                    "protocol": "freedom",
                    "settings": {
                        "finalRules": [
                            {
                                "action": "allow",
                                "network": "tcp,udp",
                                "ip": ["127.0.0.1/32"]
                            }
                        ]
                    }
                }
            ]
        });

        let mut srv_cmd = Command::new(&bin);
        srv_cmd
            .args(["run", "-c", "stdin:"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let (mut srv_child, _srv_tie) = crate::process::spawn_tied(srv_cmd).await.unwrap();
        {
            let mut stdin = srv_child.stdin.take().unwrap();
            stdin
                .write_all(&serde_json::to_vec(&server_cfg).unwrap())
                .await
                .unwrap();
            let _ = stdin.shutdown().await;
        }
        let srv_addr: SocketAddr = format!("127.0.0.1:{srv_port}").parse().unwrap();
        let mut srv_ready = false;
        for _ in 0..80 {
            if tokio::net::TcpStream::connect(srv_addr).await.is_ok() {
                srv_ready = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(srv_ready, "mock Xray VLESS server did not start on {srv_addr}");

        // 4. Acquire VLESS client bridge via VlessManager and verify refcounting + TCP + UDP!
        let vless_uri = format!("vless://{uuid}@127.0.0.1:{srv_port}?type=tcp&security=none&encryption=none#LiveTest");
        let entry = parse_single(&vless_uri).unwrap();
        let mgr = VlessManager::new();
        let lease1 = mgr.acquire_with_binary(&entry, &bin).await.expect("acquire lease1");
        let lease2 = mgr.acquire_with_binary(&entry, &bin).await.expect("acquire lease2");
        assert_eq!(lease1.addr(), lease2.addr(), "refcounted sharing reuses one tunnel");
        assert_eq!(mgr.active_count(), 1);

        // 5. Real HTTP request over reqwest -> local SOCKS5 -> Xray VLESS client -> Xray VLESS server -> local HTTP server.
        let client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(&format!("socks5h://{}", lease1.addr())).unwrap())
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let body = client
            .get(&format!("http://127.0.0.1:{http_port}/geo"))
            .send()
            .await
            .expect("HTTP through VLESS tunnel")
            .text()
            .await
            .unwrap();
        assert!(body.contains("198.51.100.77"), "unexpected HTTP body: {body}");

        // 6. Real SOCKS5 UDP_ASSOCIATE datagram through the VLESS bridge.
        let mut socks_tcp = tokio::net::TcpStream::connect(lease1.addr()).await.unwrap();
        socks_tcp.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        let mut greet = [0u8; 2];
        socks_tcp.read_exact(&mut greet).await.unwrap();
        assert_eq!(greet, [0x05, 0x00]);
        socks_tcp
            .write_all(&[0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
        let mut udp_hdr = [0u8; 10];
        socks_tcp.read_exact(&mut udp_hdr).await.unwrap();
        assert_eq!(udp_hdr[1], 0x00, "UDP_ASSOCIATE succeeded");
        let relay_port = u16::from_be_bytes([udp_hdr[8], udp_hdr[9]]);
        let relay_addr: SocketAddr = format!("127.0.0.1:{relay_port}").parse().unwrap();

        let client_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut pkt = vec![0u8, 0, 0, 0x01, 127, 0, 0, 1];
        pkt.extend_from_slice(&udp_port.to_be_bytes());
        pkt.extend_from_slice(b"HELLO_VLESS_UDP");
        client_udp.send_to(&pkt, relay_addr).await.unwrap();

        let mut recv_buf = [0u8; 1500];
        let (rn, _) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client_udp.recv_from(&mut recv_buf),
        )
        .await
        .expect("UDP reply timeout")
        .unwrap();
        assert!(
            String::from_utf8_lossy(&recv_buf[..rn]).contains("PONG:HELLO_VLESS_UDP"),
            "unexpected UDP reply: {:?}",
            &recv_buf[..rn]
        );
        drop(socks_tcp);

        // 7. Refcount cleanup: dropping lease1 keeps tunnel alive; dropping lease2 tears it down.
        let bridge_addr = lease1.addr();
        drop(lease1);
        assert_eq!(mgr.active_count(), 1);
        assert!(tokio::net::TcpStream::connect(bridge_addr).await.is_ok());
        drop(lease2);
        assert_eq!(mgr.active_count(), 0);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            tokio::net::TcpStream::connect(bridge_addr).await.is_err(),
            "bridge port closed after last lease dropped"
        );

        let _ = srv_child.kill().await;
        http_task.abort();
        udp_task.abort();
    }
}
