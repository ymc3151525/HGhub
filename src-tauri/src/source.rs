//! 官方线路检索 / 核验 / 应用。
//!
//! 只认站点自己公布的地址：种子用来拉 `GET /api/site/entries`，
//! 候选必须再过契约门禁才可应用。路径逆向不在这里做。

use crate::net::CLIENT;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 编译期兜底：上次核验过的大陆线（会过期，仅作种子）。
pub const SEED_MAINLAND: &str = "https://nv70.rlhjeyuvw.cc";
pub const SEED_MAINLAND_OLD: &str = "https://jwl1b.adihsppe.cc";
pub const SEED_PERMANENT: &str = "https://huangguoai.com";
pub const SEED_PAGES: &str = "https://huangguoai.pages.dev";

const PROBE_SECS: u64 = 8;

static FAILOVER_BUSY: AtomicBool = AtomicBool::new(false);
static LINE_NOTICE: Lazy<Mutex<Option<String>>> = Lazy::new(|| Mutex::new(None));

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
struct Disk {
    #[serde(default)]
    base: String,
    /// 官方 entries 的 latest：大陆最新地址。
    #[serde(default)]
    domestic: String,
    /// 官方 entries 的 permanent：海外地址。
    #[serde(default)]
    overseas: String,
}

struct Inner {
    base: String,
    domestic: String,
    overseas: String,
    env_locked: bool,
    file: Option<PathBuf>,
}

static STATE: Lazy<Mutex<Inner>> = Lazy::new(|| {
    let env = std::env::var("HGHUB_API_BASE")
        .ok()
        .map(|s| normalize(&s))
        .filter(|s| !s.is_empty());
    Mutex::new(Inner {
        env_locked: env.is_some(),
        base: env.unwrap_or_else(|| SEED_MAINLAND.to_string()),
        domestic: String::new(),
        overseas: String::new(),
        file: None,
    })
});

fn lock_state() -> std::sync::MutexGuard<'static, Inner> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn normalize(s: &str) -> String {
    s.trim().trim_end_matches('/').to_string()
}

pub fn base() -> String {
    lock_state().base.clone()
}

pub fn env_locked() -> bool {
    lock_state().env_locked
}

pub fn bind(dir: PathBuf) {
    let path = dir.join("source.json");
    let mut st = lock_state();
    if st.env_locked {
        st.file = Some(path);
        return;
    }
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(disk) = serde_json::from_str::<Disk>(&text) {
            let n = normalize(&disk.base);
            if n.starts_with("https://") {
                st.base = n;
            }
            let domestic = normalize(&disk.domestic);
            if domestic.starts_with("https://") {
                st.domestic = domestic;
            }
            let overseas = normalize(&disk.overseas);
            if overseas.starts_with("https://") {
                st.overseas = overseas;
            }
        }
    }
    st.file = Some(path);
}

fn persist_locked(st: &Inner) {
    if st.env_locked {
        return;
    }
    if let Some(path) = &st.file {
        let disk = Disk {
            base: st.base.clone(),
            domestic: st.domestic.clone(),
            overseas: st.overseas.clone(),
        };
        if let Ok(text) = serde_json::to_string_pretty(&disk) {
            let _ = std::fs::write(path, text);
        }
    }
}

pub fn apply_now(url: &str) -> Result<String, String> {
    let n = normalize(url);
    if !n.starts_with("https://") {
        return Err("只接受 https 官方地址".into());
    }
    let mut st = lock_state();
    if st.env_locked {
        return Err("已由环境变量 HGHUB_API_BASE 锁定".into());
    }
    st.base = n.clone();
    persist_locked(&st);
    Ok(n)
}

#[derive(Clone, Debug, Serialize)]
pub struct SourceItem {
    pub key: String,
    pub name: String,
    pub url: String,
    pub ok: bool,
    pub ms: u64,
    pub error: String,
}

async fn get_text(url: &str) -> Result<String, String> {
    let resp = CLIENT
        .get(url)
        .header("Accept", "*/*")
        .header("Referer", format!("{}/", base()))
        .timeout(Duration::from_secs(PROBE_SECS))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    Ok(text)
}

async fn get_json(url: &str) -> Result<Value, String> {
    let text = get_text(url).await?;
    serde_json::from_str::<Value>(&text).map_err(|e| e.to_string())
}

/// 契约门禁：拉一页视频，必须有条目。边缘 503 时改走直连。
pub async fn probe_feed(origin: &str) -> SourceItem {
    let origin = normalize(origin);
    let t0 = Instant::now();
    let result = async {
        let data = crate::net::fetch_data(
            &origin,
            "GET",
            "/api/videos?page=1&size=1",
            None,
            None,
            Duration::from_secs(PROBE_SECS),
        )
        .await?;
        let items = data
            .get("items")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        if items.is_empty() {
            return Err("线路通、信息流为空（契约可能已变）".into());
        }
        Ok(())
    }
    .await;
    let ms = t0.elapsed().as_millis() as u64;
    match result {
        Ok(()) => SourceItem {
            key: String::new(),
            name: String::new(),
            url: origin,
            ok: true,
            ms,
            error: String::new(),
        },
        Err(error) => SourceItem {
            key: String::new(),
            name: String::new(),
            url: origin,
            ok: false,
            ms,
            error,
        },
    }
}

fn collect_https(text: &str, into: &mut BTreeSet<String>) {
    let bytes = text.as_bytes();
    let needle = b"https://";
    let mut i = 0;
    while i + needle.len() < bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let start = i;
            i += needle.len();
            while i < bytes.len() {
                let c = bytes[i];
                if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b':' | b'/') {
                    i += 1;
                } else {
                    break;
                }
            }
            if let Ok(s) = std::str::from_utf8(&bytes[start..i]) {
                if let Some(origin) = origin_of(s) {
                    into.insert(origin);
                }
            }
        } else {
            i += 1;
        }
    }
}

fn origin_of(s: &str) -> Option<String> {
    let n = normalize(s);
    if !n.starts_with("https://") {
        return None;
    }
    let rest = &n["https://".len()..];
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() || host.contains(' ') {
        return None;
    }
    let lower = host.to_ascii_lowercase();
    if lower.contains("facebook") || lower.contains("google") || lower.contains("gstatic") {
        return None;
    }
    Some(format!("https://{host}"))
}

async fn pull_entries(origin: &str) -> Vec<(String, String, String)> {
    let url = format!("{}/api/site/entries", normalize(origin));
    let Ok(v) = get_json(&url).await else {
        return Vec::new();
    };
    let data = if v.get("status").and_then(|x| x.as_i64()) == Some(1) {
        v.get("data").cloned().unwrap_or(Value::Null)
    } else {
        v
    };
    let Some(arr) = data.get("entries").and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|e| {
            let url = origin_of(e.get("url").and_then(|x| x.as_str())?)?;
            let key = e
                .get("key")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let name = e
                .get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            Some((key, name, url))
        })
        .collect()
}

async fn pull_pages_seeds() -> Vec<String> {
    let mut found = BTreeSet::new();
    if let Ok(html) = get_text(&format!("{SEED_PAGES}/")).await {
        collect_https(&html, &mut found);
        for cap in html.split("src=").skip(1) {
            let q = cap.as_bytes().first().copied();
            if q != Some(b'"') && q != Some(b'\'') {
                continue;
            }
            let quote = q.unwrap() as char;
            if let Some(end) = cap[1..].find(quote) {
                let src = &cap[1..1 + end];
                if src.contains("publish") && src.ends_with(".js")
                    || src.contains("publish.js")
                {
                    let abs = if src.starts_with("http") {
                        src.to_string()
                    } else {
                        format!("{SEED_PAGES}/{}", src.trim_start_matches('/'))
                    };
                    if let Ok(js) = get_text(&abs).await {
                        collect_https(&js, &mut found);
                    }
                }
            }
        }
    }
    found
        .into_iter()
        .filter(|u| {
            let h = u.to_ascii_lowercase();
            !h.contains("pages.dev") && !h.contains("cloudflare") && !h.contains("gstatic")
        })
        .collect()
}

async fn official_catalog() -> Vec<(String, String, String)> {
    let mut seeds = Vec::new();
    let current = base();
    for s in [
        current.as_str(),
        SEED_MAINLAND,
        SEED_MAINLAND_OLD,
        SEED_PERMANENT,
        SEED_PAGES,
    ] {
        if !seeds.iter().any(|x: &String| x == s) {
            seeds.push(s.to_string());
        }
    }
    for extra in pull_pages_seeds().await {
        if !seeds.contains(&extra) {
            seeds.push(extra);
        }
    }

    let mut out: Vec<(String, String, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    for seed in seeds {
        for (key, name, url) in pull_entries(&seed).await {
            if seen.insert(url.clone()) {
                out.push((key, name, url));
            }
        }
    }
    out
}

fn role_url(catalog: &[(String, String, String)], key: &str) -> String {
    catalog
        .iter()
        .find(|row| row.0 == key)
        .map(|row| row.2.clone())
        .unwrap_or_default()
}

fn remember_roles(domestic: &str, overseas: &str) {
    let mut st = lock_state();
    if st.env_locked {
        return;
    }
    let domestic = normalize(domestic);
    let overseas = normalize(overseas);
    if domestic.starts_with("https://") {
        st.domestic = domestic;
    }
    if overseas.starts_with("https://") {
        st.overseas = overseas;
    }
    persist_locked(&st);
}

fn saved_roles() -> (String, String) {
    let st = lock_state();
    (st.domestic.clone(), st.overseas.clone())
}

/// 已在目标地址上时不提示。切成功返回 true，调用方应重试业务请求。
fn switch_to(url: &str, label: &str) -> bool {
    if url == base() {
        return false;
    }
    if apply_now(url).is_ok() {
        publish_notice(label);
        true
    } else {
        false
    }
}

pub async fn search() -> Value {
    let current = base();
    let catalog = official_catalog().await;
    let domestic = role_url(&catalog, "latest");
    let overseas = role_url(&catalog, "permanent");
    remember_roles(&domestic, &overseas);
    let mut items: Vec<SourceItem> = Vec::new();
    let picked: Vec<(String, String, String)> = ["latest", "permanent"]
        .into_iter()
        .filter_map(|key| catalog.iter().find(|row| row.0 == key).cloned())
        .collect();
    if picked.is_empty() {
        let mut probe = probe_feed(&current).await;
        probe.key = "current".into();
        probe.name = "当前线路".into();
        items.push(probe);
    } else {
        for (key, name, url) in picked {
            let mut probe = probe_feed(&url).await;
            probe.key = key;
            probe.name = name;
            items.push(probe);
        }
    }
    let (domestic, overseas) = saved_roles();
    json!({
        "current": current,
        "domestic": domestic,
        "overseas": overseas,
        "env_locked": env_locked(),
        "items": items,
    })
}

/// 国内优先。国内不通再切国外。环境变量锁定时不切。
/// 返回 true 表示调用方应重试业务请求。
pub async fn failover_if_needed() -> bool {
    if env_locked() {
        return false;
    }
    let before = base();
    if FAILOVER_BUSY.swap(true, Ordering::SeqCst) {
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if !FAILOVER_BUSY.load(Ordering::SeqCst) {
                break;
            }
        }
        return base() != before || probe_feed(&base()).await.ok;
    }
    let _guard = FailoverGuard;
    let catalog = official_catalog().await;
    remember_roles(&role_url(&catalog, "latest"), &role_url(&catalog, "permanent"));
    let (domestic, overseas) = saved_roles();

    if domestic.starts_with("https://") && probe_feed(&domestic).await.ok {
        return switch_to(&domestic, "国内");
    }
    if overseas.starts_with("https://") && probe_feed(&overseas).await.ok {
        return switch_to(&overseas, "国外");
    }
    false
}

pub async fn apply_verified(url: &str) -> Result<String, String> {
    if env_locked() {
        return Err("已由环境变量 HGHUB_API_BASE 锁定".into());
    }
    let n = normalize(url);
    let catalog = official_catalog().await;
    if !catalog.iter().any(|(_, _, u)| u == &n) && n != base() {
        return Err("不是官方 entries 公布的地址".into());
    }
    let probe = probe_feed(&n).await;
    if !probe.ok {
        return Err(if probe.error.is_empty() {
            "核验未通过".into()
        } else {
            probe.error
        });
    }
    apply_now(&n)
}

struct FailoverGuard;
impl Drop for FailoverGuard {
    fn drop(&mut self) {
        FAILOVER_BUSY.store(false, Ordering::SeqCst);
    }
}

fn publish_notice(label: &str) {
    let text = label.trim();
    let text = if text.is_empty() { "新线路" } else { text };
    let mut slot = LINE_NOTICE.lock().unwrap_or_else(|e| e.into_inner());
    *slot = Some(text.to_string());
}

/// 取走一次「已自动换线」提示。没有则返回空。
pub fn take_notice() -> Option<String> {
    LINE_NOTICE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

pub fn status() -> Value {
    let (domestic, overseas) = saved_roles();
    json!({
        "base": base(),
        "domestic": domestic,
        "overseas": overseas,
        "env_locked": env_locked(),
    })
}
