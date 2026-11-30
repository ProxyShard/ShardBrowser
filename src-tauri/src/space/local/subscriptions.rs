use crate::store;
use anyhow::{Context, Result};
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
    Engine as _,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

use super::proxy::{
    self, parse_single, percent_decode_userinfo, purge_history, rotation_set, ProxyEntry,
    ProxyKind,
};

const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_INTERVAL_HOURS: u32 = 12;

/// Serializes read-modify-write across `proxy-subscriptions.json` and `proxies.json`.
/// Never held across an `.await`.
static STORE_LOCK: Mutex<()> = Mutex::new(());

fn lock_store() -> Result<std::sync::MutexGuard<'static, ()>> {
    STORE_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("subscription store lock poisoned"))
}

fn now_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("@{secs}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxySubscription {
    pub id: String,
    pub url: String,
    pub name: String,
    #[serde(default)]
    pub name_override: bool,
    #[serde(default = "default_auto_update")]
    pub auto_update: bool,
    #[serde(default = "default_interval_hours")]
    pub update_interval_hours: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_page_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub announce_url: Option<String>,
    #[serde(default)]
    pub node_count: usize,
    #[serde(default)]
    pub skipped_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_updated: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

fn default_auto_update() -> bool {
    true
}

fn default_interval_hours() -> u32 {
    DEFAULT_INTERVAL_HOURS
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SubscriptionStore {
    #[serde(default)]
    pub subscriptions: Vec<ProxySubscription>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionSyncResult {
    pub subscription: ProxySubscription,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SubscriptionUpdatePatch {
    pub name: Option<String>,
    pub url: Option<String>,
    pub auto_update: Option<bool>,
    pub update_interval_hours: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct ParsedSubscription {
    pub title: Option<String>,
    pub update_interval_hours: Option<u32>,
    pub upload_bytes: Option<u64>,
    pub download_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub expire_at: Option<i64>,
    pub web_page_url: Option<String>,
    pub support_url: Option<String>,
    pub announce: Option<String>,
    pub announce_url: Option<String>,
    pub entries: Vec<ProxyEntry>,
    pub skipped_count: usize,
}

fn load_store_unlocked() -> Result<SubscriptionStore> {
    let path = store::subscriptions_path()?;
    if !path.exists() {
        return Ok(SubscriptionStore::default());
    }
    let body = fs::read_to_string(&path)?;
    if body.trim().is_empty() {
        return Ok(SubscriptionStore::default());
    }
    let store_data: SubscriptionStore = serde_json::from_str(&body)
        .with_context(|| format!("could not parse {}", path.display()))?;
    Ok(store_data)
}

fn save_store_unlocked(s: &SubscriptionStore) -> Result<()> {
    let path = store::subscriptions_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(s)?;
    fs::write(&tmp, &body)?;
    if fs::rename(&tmp, &path).is_err() {
        fs::write(&path, &body)?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

pub fn validate_subscription_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("subscription URL is required");
    }
    let parsed = Url::parse(trimmed).context("subscription URL is not valid")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        anyhow::bail!("subscription URL must start with http:// or https://");
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        anyhow::bail!("subscription URL must include a host");
    }
    Ok(parsed.to_string())
}

fn same_subscription_url(a: &str, b: &str) -> bool {
    match (Url::parse(a.trim()), Url::parse(b.trim())) {
        (Ok(ua), Ok(ub)) => ua == ub,
        _ => a.trim().eq_ignore_ascii_case(b.trim()),
    }
}

pub fn sanitize_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none_or(str::is_empty) {
        return None;
    }
    Some(parsed.to_string())
}

fn try_decode_base64(input: &str) -> Option<String> {
    let compact: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    let bytes = STANDARD
        .decode(&compact)
        .or_else(|_| STANDARD_NO_PAD.decode(&compact))
        .or_else(|_| URL_SAFE.decode(&compact))
        .or_else(|_| URL_SAFE_NO_PAD.decode(&compact))
        .ok()?;
    String::from_utf8(bytes).ok()
}

pub fn decode_header_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("base64:")
        .or_else(|| trimmed.strip_prefix("BASE64:"))
    {
        if let Some(decoded) = try_decode_base64(rest.trim()) {
            return decoded.replace("\r\n", "\n").trim().to_string();
        }
    }
    // Check case-insensitive prefix cleanly as well (e.g., Base64:)
    if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("base64:") {
        if let Some(decoded) = try_decode_base64(trimmed[7..].trim()) {
            return decoded.replace("\r\n", "\n").trim().to_string();
        }
    }
    percent_decode_userinfo(trimmed)
        .replace("\r\n", "\n")
        .trim()
        .to_string()
}

pub fn parse_userinfo(raw: &str) -> (Option<u64>, Option<u64>, Option<u64>, Option<i64>) {
    let mut upload = None;
    let mut download = None;
    let mut total = None;
    let mut expire = None;
    for part in raw.split(';') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "upload" => upload = val.parse::<u64>().ok(),
            "download" => download = val.parse::<u64>().ok(),
            "total" => total = val.parse::<u64>().ok().filter(|&n| n > 0),
            "expire" => expire = val.parse::<i64>().ok().filter(|&n| n > 0),
            _ => {}
        }
    }
    (upload, download, total, expire)
}

pub fn parse_content_disposition_filename(raw: &str) -> Option<String> {
    for part in raw.split(';') {
        let p = part.trim();
        if let Some((k, v)) = p.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().trim_matches('"');
            if key == "filename*" {
                let encoded = val
                    .split_once("''")
                    .map(|(_, rest)| rest)
                    .unwrap_or(val);
                let decoded = percent_decode_userinfo(encoded)
                    .trim_end_matches(".txt")
                    .trim_end_matches(".yaml")
                    .trim_end_matches(".yml")
                    .trim()
                    .to_string();
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            } else if key == "filename" {
                let decoded = percent_decode_userinfo(val)
                    .trim_end_matches(".txt")
                    .trim_end_matches(".yaml")
                    .trim_end_matches(".yml")
                    .trim()
                    .to_string();
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            }
        }
    }
    None
}

fn contains_known_scheme(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "vless://",
        "socks5://",
        "socks5h://",
        "http://",
        "https://",
        "vmess://",
        "trojan://",
        "ss://",
        "ssr://",
        "hysteria://",
        "hysteria2://",
        "hy2://",
        "tuic://",
        "wireguard://",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

pub fn decode_subscription_body(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || contains_known_scheme(trimmed) {
        return raw.to_string();
    }
    if let Some(decoded) = try_decode_base64(trimmed) {
        if contains_known_scheme(&decoded)
            || decoded.lines().any(|l| {
                let t = l.trim();
                t.starts_with('#') || t.contains(':')
            })
        {
            return decoded;
        }
    }
    raw.to_string()
}

fn is_supported_scheme(line: &str) -> bool {
    if !line.contains("://") {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    lower.starts_with("vless://")
        || lower.starts_with("socks5://")
        || lower.starts_with("socks5h://")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
}

fn header_lookup<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

pub fn derive_default_name(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "Subscription".to_string())
}

pub fn parse_subscription_payload(
    url: &str,
    headers: &[(String, String)],
    body_raw: &str,
) -> ParsedSubscription {
    let mut title = header_lookup(headers, "profile-title")
        .map(decode_header_value)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            header_lookup(headers, "content-disposition")
                .and_then(parse_content_disposition_filename)
        });
    let mut update_interval_hours = header_lookup(headers, "profile-update-interval")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map(|h| h.clamp(1, 720));
    let mut userinfo = header_lookup(headers, "subscription-userinfo")
        .map(parse_userinfo)
        .unwrap_or((None, None, None, None));
    let mut web_page_url =
        header_lookup(headers, "profile-web-page-url").and_then(sanitize_http_url);
    let mut support_url = header_lookup(headers, "support-url").and_then(sanitize_http_url);
    let mut announce = header_lookup(headers, "announce")
        .map(decode_header_value)
        .filter(|s| !s.is_empty());
    let mut announce_url = header_lookup(headers, "announce-url").and_then(sanitize_http_url);

    let decoded_body = decode_subscription_body(body_raw);
    let mut entries: Vec<ProxyEntry> = Vec::new();
    let mut skipped_count = 0usize;

    for raw in decoded_body.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix('#') {
            let trimmed_comment = comment.trim();
            if let Some((directive, val)) = trimmed_comment.split_once(':') {
                let dkey = directive.trim().to_ascii_lowercase();
                let dval = val.trim();
                match dkey.as_str() {
                    "profile-title" if title.is_none() => {
                        let v = decode_header_value(dval);
                        if !v.is_empty() {
                            title = Some(v);
                        }
                    }
                    "profile-update-interval" if update_interval_hours.is_none() => {
                        update_interval_hours =
                            dval.parse::<u32>().ok().map(|h| h.clamp(1, 720));
                    }
                    "subscription-userinfo"
                        if userinfo == (None, None, None, None) =>
                    {
                        userinfo = parse_userinfo(dval);
                    }
                    "profile-web-page-url" if web_page_url.is_none() => {
                        web_page_url = sanitize_http_url(dval);
                    }
                    "support-url" if support_url.is_none() => {
                        support_url = sanitize_http_url(dval);
                    }
                    "announce" if announce.is_none() => {
                        let v = decode_header_value(dval);
                        if !v.is_empty() {
                            announce = Some(v);
                        }
                    }
                    "announce-url" if announce_url.is_none() => {
                        announce_url = sanitize_http_url(dval);
                    }
                    _ => {}
                }
            }
            continue;
        }

        if !is_supported_scheme(line) {
            skipped_count += 1;
            continue;
        }

        if let Some(entry) = parse_single(line) {
            if !entries.iter().any(|x| x.same_proxy(&entry)) {
                entries.push(entry);
            }
        } else {
            skipped_count += 1;
        }
    }

    if title.is_none() {
        title = Some(derive_default_name(url));
    }

    ParsedSubscription {
        title,
        update_interval_hours,
        upload_bytes: userinfo.0,
        download_bytes: userinfo.1,
        total_bytes: userinfo.2,
        expire_at: userinfo.3,
        web_page_url,
        support_url,
        announce,
        announce_url,
        entries,
        skipped_count,
    }
}

async fn fetch_subscription(url: &str) -> Result<ParsedSubscription> {
    let valid_url = validate_subscription_url(url)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::limited(5))
        .user_agent("ShardBrowser/2.1 (v2rayN; Clash; Hiddify)")
        .build()
        .context("could not build subscription HTTP client")?;
    let resp = client
        .get(&valid_url)
        .send()
        .await
        .with_context(|| format!("could not fetch subscription from {valid_url}"))?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("subscription server returned HTTP {}", status.as_u16());
    }
    let headers: Vec<(String, String)> = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|s| (k.as_str().to_ascii_lowercase(), s.to_string()))
        })
        .collect();
    let bytes = resp
        .bytes()
        .await
        .context("could not read subscription response body")?;
    if bytes.len() > MAX_BODY_BYTES {
        anyhow::bail!("subscription response exceeded 8 MiB limit");
    }
    let body = String::from_utf8_lossy(&bytes).into_owned();
    Ok(parse_subscription_payload(&valid_url, &headers, &body))
}

fn sync_proxies_unlocked(
    sub_id: &str,
    parsed: Vec<ProxyEntry>,
) -> Result<(usize, usize, usize, Vec<String>)> {
    let mut proxy_store = proxy::load()?;
    let mut existing_sub: Vec<ProxyEntry> = Vec::new();
    let mut other_proxies: Vec<ProxyEntry> = Vec::new();
    for p in proxy_store.proxies {
        if p.subscription_id.as_deref() == Some(sub_id) {
            existing_sub.push(p);
        } else {
            other_proxies.push(p);
        }
    }

    let mut used = vec![false; existing_sub.len()];
    let mut matched_idx: Vec<Option<usize>> = vec![None; parsed.len()];

    // Pass 1: exact same_proxy match
    for (pi, p) in parsed.iter().enumerate() {
        if let Some(ei) = existing_sub
            .iter()
            .enumerate()
            .find(|(idx, old)| !used[*idx] && old.same_proxy(p))
            .map(|(idx, _)| idx)
        {
            used[ei] = true;
            matched_idx[pi] = Some(ei);
        }
    }

    // Count endpoint keys across existing unused + incoming unmatched so ambiguous session-routed gateways don't cross-bind
    let endpoint_key = |p: &ProxyEntry| {
        (
            matches!(p.kind, ProxyKind::Vless),
            format!("{:?}", p.kind),
            p.host.clone(),
            p.port,
            p.username.clone(),
        )
    };
    let mut old_key_counts: HashMap<_, usize> = HashMap::new();
    for (ei, old) in existing_sub.iter().enumerate() {
        if !used[ei] {
            *old_key_counts.entry(endpoint_key(old)).or_insert(0) += 1;
        }
    }

    // Pass 2: endpoint match when unique (keeps proxy id & profile bindings if node params/name changed)
    for (pi, p) in parsed.iter().enumerate() {
        if matched_idx[pi].is_some() {
            continue;
        }
        let k = endpoint_key(p);
        if old_key_counts.get(&k).copied().unwrap_or(0) == 1 {
            if let Some(ei) = existing_sub
                .iter()
                .enumerate()
                .find(|(idx, old)| !used[*idx] && endpoint_key(old) == k)
                .map(|(idx, _)| idx)
            {
                used[ei] = true;
                matched_idx[pi] = Some(ei);
            }
        }
    }

    let mut added = 0usize;
    let mut updated = 0usize;
    let mut synced: Vec<ProxyEntry> = Vec::with_capacity(parsed.len());

    for (pi, mut p) in parsed.into_iter().enumerate() {
        p.subscription_id = Some(sub_id.to_string());
        if let Some(ei) = matched_idx[pi] {
            let old = &existing_sub[ei];
            p.id = old.id.clone();
            if p.notes.is_empty() && !old.notes.is_empty() {
                p.notes = old.notes.clone();
            }
            if p.country.is_empty() && !old.country.is_empty() {
                p.country = old.country.clone();
            }
            updated += 1;
        } else {
            if p.id.is_empty() {
                p.id = uuid::Uuid::new_v4().to_string();
            }
            added += 1;
        }
        synced.push(p);
    }

    let removed_ids: Vec<String> = existing_sub
        .into_iter()
        .enumerate()
        .filter(|(idx, _)| !used[*idx])
        .map(|(_, old)| old.id)
        .collect();
    let removed = removed_ids.len();

    other_proxies.extend(synced);
    proxy_store.proxies = other_proxies;
    proxy::save(&proxy_store)?;

    Ok((added, updated, removed, removed_ids))
}

fn cleanup_proxy_metadata(ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let _ = purge_history(ids);
    for id in ids {
        let _ = rotation_set(id, None);
    }
}

pub(in crate::space) fn list() -> Result<Vec<ProxySubscription>> {
    let _guard = lock_store()?;
    Ok(load_store_unlocked()?.subscriptions)
}

pub(in crate::space) async fn add(
    url: String,
    name: Option<String>,
    auto_update: Option<bool>,
    update_interval_hours: Option<u32>,
) -> Result<SubscriptionSyncResult> {
    let valid_url = validate_subscription_url(&url)?;
    {
        let _guard = lock_store()?;
        let store_data = load_store_unlocked()?;
        if store_data
            .subscriptions
            .iter()
            .any(|s| same_subscription_url(&s.url, &valid_url))
        {
            anyhow::bail!("a subscription with this URL already exists");
        }
    }

    let parsed = fetch_subscription(&valid_url).await?;
    let skipped = parsed.skipped_count;
    let node_count = parsed.entries.len();
    let custom_name = name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let sub_id = uuid::Uuid::new_v4().to_string();
    let interval = update_interval_hours
        .or(parsed.update_interval_hours)
        .unwrap_or(DEFAULT_INTERVAL_HOURS)
        .clamp(1, 720);

    let sub = ProxySubscription {
        id: sub_id.clone(),
        url: valid_url.clone(),
        name: custom_name
            .clone()
            .or_else(|| parsed.title.clone())
            .unwrap_or_else(|| derive_default_name(&valid_url)),
        name_override: custom_name.is_some(),
        auto_update: auto_update.unwrap_or(true),
        update_interval_hours: interval,
        upload_bytes: parsed.upload_bytes,
        download_bytes: parsed.download_bytes,
        total_bytes: parsed.total_bytes,
        expire_at: parsed.expire_at,
        web_page_url: parsed.web_page_url,
        support_url: parsed.support_url,
        announce: parsed.announce,
        announce_url: parsed.announce_url,
        node_count,
        skipped_count: skipped,
        last_updated: Some(now_stamp()),
        last_error: None,
    };

    let (added, updated, removed, removed_ids) = {
        let _guard = lock_store()?;
        let mut store_data = load_store_unlocked()?;
        if store_data
            .subscriptions
            .iter()
            .any(|s| same_subscription_url(&s.url, &valid_url))
        {
            anyhow::bail!("a subscription with this URL already exists");
        }
        let sync_res = sync_proxies_unlocked(&sub_id, parsed.entries)?;
        store_data.subscriptions.push(sub.clone());
        save_store_unlocked(&store_data)?;
        sync_res
    };
    cleanup_proxy_metadata(&removed_ids);

    Ok(SubscriptionSyncResult {
        subscription: sub,
        added,
        updated,
        removed,
        skipped,
    })
}

pub(in crate::space) async fn refresh(id: &str) -> Result<SubscriptionSyncResult> {
    let url = {
        let _guard = lock_store()?;
        let store_data = load_store_unlocked()?;
        let sub = store_data
            .subscriptions
            .iter()
            .find(|s| s.id == id)
            .with_context(|| format!("no subscription with id {id}"))?;
        sub.url.clone()
    };

    let parsed = match fetch_subscription(&url).await {
        Ok(p) => p,
        Err(err) => {
            let msg = format!("{err:#}");
            if let Ok(_guard) = lock_store() {
                if let Ok(mut store_data) = load_store_unlocked() {
                    if let Some(slot) = store_data.subscriptions.iter_mut().find(|s| s.id == id) {
                        slot.last_error = Some(msg);
                        let _ = save_store_unlocked(&store_data);
                    }
                }
            }
            return Err(err);
        }
    };

    let skipped = parsed.skipped_count;
    let node_count = parsed.entries.len();

    let (updated_sub, added, updated, removed, removed_ids) = {
        let _guard = lock_store()?;
        let mut store_data = load_store_unlocked()?;
        let slot = store_data
            .subscriptions
            .iter_mut()
            .find(|s| s.id == id)
            .with_context(|| format!("no subscription with id {id}"))?;

        if !slot.name_override {
            if let Some(title) = parsed.title.clone() {
                slot.name = title;
            }
        }
        if let Some(interval) = parsed.update_interval_hours {
            slot.update_interval_hours = interval;
        }
        slot.upload_bytes = parsed.upload_bytes;
        slot.download_bytes = parsed.download_bytes;
        slot.total_bytes = parsed.total_bytes;
        slot.expire_at = parsed.expire_at;
        slot.web_page_url = parsed.web_page_url;
        slot.support_url = parsed.support_url;
        slot.announce = parsed.announce;
        slot.announce_url = parsed.announce_url;
        slot.node_count = node_count;
        slot.skipped_count = skipped;
        slot.last_updated = Some(now_stamp());
        slot.last_error = None;
        let out_sub = slot.clone();

        let (added, updated, removed, removed_ids) =
            sync_proxies_unlocked(id, parsed.entries)?;
        save_store_unlocked(&store_data)?;
        (out_sub, added, updated, removed, removed_ids)
    };
    cleanup_proxy_metadata(&removed_ids);

    Ok(SubscriptionSyncResult {
        subscription: updated_sub,
        added,
        updated,
        removed,
        skipped,
    })
}

pub(in crate::space) fn update(
    id: &str,
    patch: SubscriptionUpdatePatch,
) -> Result<ProxySubscription> {
    let _guard = lock_store()?;
    let mut store_data = load_store_unlocked()?;

    let validated_url = match patch.url {
        Some(ref u) => Some(validate_subscription_url(u)?),
        None => None,
    };
    if let Some(ref new_url) = validated_url {
        if store_data
            .subscriptions
            .iter()
            .any(|s| s.id != id && same_subscription_url(&s.url, new_url))
        {
            anyhow::bail!("a subscription with this URL already exists");
        }
    }

    let slot = store_data
        .subscriptions
        .iter_mut()
        .find(|s| s.id == id)
        .with_context(|| format!("no subscription with id {id}"))?;

    if let Some(new_url) = validated_url {
        slot.url = new_url;
    }
    if let Some(name) = patch.name {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            slot.name = derive_default_name(&slot.url);
            slot.name_override = false;
        } else {
            slot.name = trimmed.to_string();
            slot.name_override = true;
        }
    }
    if let Some(auto_update) = patch.auto_update {
        slot.auto_update = auto_update;
    }
    if let Some(hours) = patch.update_interval_hours {
        slot.update_interval_hours = hours.clamp(1, 720);
    }
    let out = slot.clone();
    save_store_unlocked(&store_data)?;
    Ok(out)
}

pub(in crate::space) fn delete(id: &str, remove_proxies: bool) -> Result<usize> {
    let removed_ids = {
        let _guard = lock_store()?;
        let mut store_data = load_store_unlocked()?;
        let before = store_data.subscriptions.len();
        store_data.subscriptions.retain(|s| s.id != id);
        if store_data.subscriptions.len() == before {
            anyhow::bail!("no subscription with id {id}");
        }

        let mut proxy_store = proxy::load()?;
        let mut ids_to_purge = Vec::new();
        if remove_proxies {
            proxy_store.proxies.retain(|p| {
                let matches = p.subscription_id.as_deref() == Some(id);
                if matches {
                    ids_to_purge.push(p.id.clone());
                }
                !matches
            });
        } else {
            for p in &mut proxy_store.proxies {
                if p.subscription_id.as_deref() == Some(id) {
                    p.subscription_id = None;
                }
            }
        }
        proxy::save(&proxy_store)?;
        save_store_unlocked(&store_data)?;
        ids_to_purge
    };
    cleanup_proxy_metadata(&removed_ids);
    Ok(removed_ids.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;

    fn sample_vless(uuid: &str, host: &str, port: u16, label: &str) -> String {
        format!(
            "vless://{uuid}@{host}:{port}?encryption=none&flow=xtls-rprx-vision&security=reality&fp=chrome&pbk=mA1-key&sid=a1b2&sni=example.com&type=tcp#{label}"
        )
    }

    #[test]
    fn decodes_base64_header_and_userinfo_and_content_disposition() {
        assert_eq!(
            decode_header_value("base64:8J+UpSBTaGFyZE5ldCBWUE4="),
            "🔥 ShardNet VPN"
        );
        assert_eq!(decode_header_value("ShardNet%20Global"), "ShardNet Global");

        assert_eq!(
            parse_userinfo("upload=123; download=4567; total=536870912000; expire=1802000000"),
            (Some(123), Some(4567), Some(536870912000), Some(1802000000))
        );
        assert_eq!(
            parse_userinfo("upload=0; download=0; total=0; expire=0"),
            (Some(0), Some(0), None, None)
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename*=UTF-8''My%20Sub%20Name.txt"),
            Some("My Sub Name".to_string())
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"demo-feed.txt\""),
            Some("demo-feed".to_string())
        );
    }

    #[test]
    fn validates_urls_and_sanitizes_metadata_links() {
        assert!(validate_subscription_url("https://sub.example.com/feed/abc").is_ok());
        assert!(validate_subscription_url("http://127.0.0.1:8080/sub").is_ok());
        assert!(validate_subscription_url("file:///etc/passwd").is_err());
        assert!(validate_subscription_url("javascript:alert(1)").is_err());

        assert_eq!(sanitize_http_url("javascript:alert(1)"), None);
        assert_eq!(
            sanitize_http_url("https://support.example.com/help"),
            Some("https://support.example.com/help".to_string())
        );
    }

    #[test]
    fn parses_base64_and_plaintext_bodies_and_extracts_flags_and_skipped_count() {
        let body_plain = [
            sample_vless("11111111-1111-4111-8111-111111111111", "nl.example.net", 443, "🇳🇱%20Amsterdam%2001"),
            sample_vless("22222222-2222-4222-8222-222222222222", "de.example.net", 443, "🇩🇪 Frankfurt 02"),
            "hysteria2://secret@hy.example.net:443#DE%20Hysteria".to_string(),
            "trojan://pass@tr.example.net:443#SE%20Trojan".to_string(),
            "socks5://user:pass@se.example.net:1080#🇸🇪%20Stockholm".to_string(),
        ]
        .join("\n");
        let b64_body = STANDARD.encode(&body_plain);

        let headers = vec![
            ("profile-title".into(), "base64:U2hhcmROZXQgVGVzdA==".into()),
            ("profile-update-interval".into(), "6".into()),
            ("subscription-userinfo".into(), "upload=100; download=2000; total=10000; expire=1900000000".into()),
            ("profile-web-page-url".into(), "https://example.com".into()),
            ("support-url".into(), "https://example.com/support".into()),
            ("announce".into(), "base64:TGluZSAxCkxpbmUgMg==".into()),
            ("announce-url".into(), "https://example.com/news".into()),
        ];

        let parsed = parse_subscription_payload("https://sub.example.com/token", &headers, &b64_body);
        assert_eq!(parsed.title.as_deref(), Some("ShardNet Test"));
        assert_eq!(parsed.update_interval_hours, Some(6));
        assert_eq!(parsed.upload_bytes, Some(100));
        assert_eq!(parsed.download_bytes, Some(2000));
        assert_eq!(parsed.total_bytes, Some(10000));
        assert_eq!(parsed.expire_at, Some(1900000000));
        assert_eq!(parsed.announce.as_deref(), Some("Line 1\nLine 2"));
        assert_eq!(parsed.entries.len(), 3);
        assert_eq!(parsed.skipped_count, 2);
        assert_eq!(parsed.entries[0].country, "NL");
        assert_eq!(parsed.entries[0].name, "🇳🇱 Amsterdam 01");
        assert_eq!(parsed.entries[1].country, "DE");
        assert_eq!(parsed.entries[2].country, "SE");
        assert_eq!(parsed.entries[2].kind, ProxyKind::Socks5);
    }

    #[test]
    fn sync_preserves_ids_notes_and_manual_proxies_and_handles_delete_modes() {
        let _dir = store::test_root("subs_sync_test");
        let _guard = lock_store().unwrap();

        let manual = ProxyEntry {
            id: "manual-1".into(),
            name: "Manual SOCKS".into(),
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port: 1080,
            username: String::new(),
            password: String::new(),
            country: "US".into(),
            notes: "keep me".into(),
            vless: None,
            subscription_id: None,
        };
        proxy::save(&proxy::ProxyStore {
            proxies: vec![manual.clone()],
        })
        .unwrap();

        let sub_id = "sub-1";
        let e1 = parse_single(&sample_vless("11111111-1111-4111-8111-111111111111", "a.example.net", 443, "🇳🇱 Node A")).unwrap();
        let e2 = parse_single(&sample_vless("22222222-2222-4222-8222-222222222222", "b.example.net", 443, "🇩🇪 Node B")).unwrap();
        let (added, updated, removed, _) = sync_proxies_unlocked(sub_id, vec![e1, e2]).unwrap();
        assert_eq!((added, updated, removed), (2, 0, 0));

        let stored_after_first = proxy::load().unwrap().proxies;
        assert_eq!(stored_after_first.len(), 3);
        let id_a = stored_after_first.iter().find(|p| p.host == "a.example.net").unwrap().id.clone();

        // Add note on Node A, then refresh with Node A renamed, Node B removed, Node C added.
        let mut with_note = proxy::load().unwrap();
        with_note.proxies.iter_mut().find(|p| p.id == id_a).unwrap().notes = "custom note".into();
        proxy::save(&with_note).unwrap();

        let e1_renamed = parse_single(&sample_vless("11111111-1111-4111-8111-111111111111", "a.example.net", 443, "🇳🇱 Node A v2")).unwrap();
        let e3 = parse_single(&sample_vless("33333333-3333-4333-8333-333333333333", "c.example.net", 443, "🇸🇪 Node C")).unwrap();
        let (added2, updated2, removed2, _) = sync_proxies_unlocked(sub_id, vec![e1_renamed, e3]).unwrap();
        assert_eq!((added2, updated2, removed2), (1, 1, 1));

        let after_second = proxy::load().unwrap().proxies;
        assert_eq!(after_second.len(), 3);
        let kept_a = after_second.iter().find(|p| p.id == id_a).unwrap();
        assert_eq!(kept_a.name, "🇳🇱 Node A v2");
        assert_eq!(kept_a.notes, "custom note");
        assert!(after_second.iter().any(|p| p.id == "manual-1" && p.subscription_id.is_none()));
        assert!(!after_second.iter().any(|p| p.host == "b.example.net"));

        // Save subscription record, test delete(remove_proxies = false) converts nodes to manual.
        save_store_unlocked(&SubscriptionStore {
            subscriptions: vec![ProxySubscription {
                id: sub_id.into(),
                url: "https://example.com/sub".into(),
                name: "Example".into(),
                name_override: false,
                auto_update: true,
                update_interval_hours: 12,
                upload_bytes: None,
                download_bytes: None,
                total_bytes: None,
                expire_at: None,
                web_page_url: None,
                support_url: None,
                announce: None,
                announce_url: None,
                node_count: 2,
                skipped_count: 0,
                last_updated: None,
                last_error: None,
            }],
        })
        .unwrap();
        drop(_guard);

        let detached = delete(sub_id, false).unwrap();
        assert_eq!(detached, 0);
        let after_detach = proxy::load().unwrap().proxies;
        assert_eq!(after_detach.len(), 3);
        assert!(after_detach.iter().all(|p| p.subscription_id.is_none()));

        // Re-attach and test delete(remove_proxies = true) removes all nodes of the subscription.
        {
            let _g = lock_store().unwrap();
            let e_del = parse_single(&sample_vless("44444444-4444-4444-8444-444444444444", "d.example.net", 443, "🇳🇱 Node D")).unwrap();
            sync_proxies_unlocked("sub-2", vec![e_del]).unwrap();
            save_store_unlocked(&SubscriptionStore {
                subscriptions: vec![ProxySubscription {
                    id: "sub-2".into(),
                    url: "https://example.com/sub2".into(),
                    name: "Example 2".into(),
                    name_override: false,
                    auto_update: false,
                    update_interval_hours: 24,
                    upload_bytes: None,
                    download_bytes: None,
                    total_bytes: None,
                    expire_at: None,
                    web_page_url: None,
                    support_url: None,
                    announce: None,
                    announce_url: None,
                    node_count: 1,
                    skipped_count: 0,
                    last_updated: None,
                    last_error: None,
                }],
            })
            .unwrap();
        }
        let wiped = delete("sub-2", true).unwrap();
        assert_eq!(wiped, 1);
        assert!(!proxy::load().unwrap().proxies.iter().any(|p| p.host == "d.example.net"));
    }

    #[test]
    #[ignore]
    fn live_subscription_fetch_and_delete() {
        let url = std::env::var("SHARDX_TEST_SUB_URL")
            .expect("SHARDX_TEST_SUB_URL must be set to run live subscription test");
        let _dir = store::test_root("subs_live_smoke");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let res = add(url, None, Some(true), None).await.expect("live add succeeds");
            assert!(
                res.subscription.node_count > 0,
                "expected at least one supported proxy node, got 0"
            );
            assert!(res.added > 0);
            let listed = list().unwrap();
            assert_eq!(listed.len(), 1);
            let sub_id = res.subscription.id.clone();
            let refreshed = refresh(&sub_id).await.expect("live refresh succeeds");
            assert_eq!(refreshed.removed, 0);
            assert_eq!(refreshed.added, 0);
            assert_eq!(refreshed.updated, res.subscription.node_count);
            let deleted = delete(&sub_id, true).expect("live delete succeeds");
            assert_eq!(deleted, res.subscription.node_count);
            assert!(list().unwrap().is_empty());
        });
    }
}
