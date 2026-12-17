//! 网络层：与上游站点对话。
//!
//! 站点把全部 `/api/**` 调用收敛成 `POST /api/edge/request` 的信封，
//! 我们只实现这一个入口，其余接口都是「填 path」。
//!
//! 基址由 `source` 模块热切换；主站可能 DNS 污染。

use crate::source;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use once_cell::sync::Lazy;
use serde_json::{json, Value};
use std::time::Duration;

pub const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

pub static CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .user_agent(UA)
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        .gzip(true)
        .brotli(true)
        .pool_idle_timeout(Duration::from_secs(60))
        .build()
        .expect("build http client")
});

/// 站点偶发 TLS 抖动（实测），统一重试。
async fn with_retry<F, Fut, T>(mut f: F) -> Result<T, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let mut last = String::from("network error");
    for attempt in 0..3 {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) => {
                last = e;
                if attempt < 2 {
                    tokio::time::sleep(Duration::from_millis(350 * (attempt as u64 + 1))).await;
                }
            }
        }
    }
    Err(last)
}

fn looks_like_transport(err: &str) -> bool {
    if err == "401" {
        return false;
    }
    let e = err.to_ascii_lowercase();
    e.contains("error sending")
        || e.contains("timed out")
        || e.contains("timeout")
        || e.contains("dns")
        || e.contains("connect")
        || e.contains("tls")
        || e.contains("certificate")
        || e.contains("pkix")
        || e.contains("reset")
        || e.contains("eof")
        || e.contains("unreachable")
        || e.starts_with("http 5")
        || e.starts_with("http 404")
        || e.starts_with("http 502")
        || e.starts_with("http 503")
}

/// 这条基址已经不是可用的官方接口（连不上、证书失败、或返回了网页）。
/// 登录失效和业务错误不在这里，避免误切线路。
fn looks_like_dead_origin(err: &str) -> bool {
    if err == "401" || err.starts_with("HTTP 401") || err.starts_with("HTTP 403") {
        return false;
    }
    if looks_like_transport(err) {
        return true;
    }
    let e = err.to_ascii_lowercase();
    e.contains("expected value") || e.contains("<!doctype") || e.contains("<html")
}

fn is_http_503(err: &str) -> bool {
    err.to_ascii_lowercase().contains("http 503")
}

fn unwrap_envelope(value: Value) -> Result<Value, String> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    if value.get("status").and_then(|v| v.as_i64()) == Some(1)
        || (value.get("status").is_none() && value.get("data").is_some())
    {
        return Ok(value.get("data").cloned().unwrap_or(Value::Null));
    }
    Err(value
        .get("msg")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("接口返回失败")
        .to_string())
}

async fn read_body(resp: reqwest::Response) -> Result<Value, String> {
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err("401".to_string());
    }
    if !status.is_success() {
        return Err(format!("HTTP {status}: {}", &text[..text.len().min(160)]));
    }
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    let value = serde_json::from_str::<Value>(&text)
        .map_err(|e| format!("{e}: {}", &text[..text.len().min(160)]))?;
    unwrap_envelope(value)
}

fn authed(
    req: reqwest::RequestBuilder,
    origin: &str,
    token: Option<&str>,
    timeout: Duration,
) -> reqwest::RequestBuilder {
    let req = req
        .header("Accept", "application/json")
        .header("Referer", format!("{origin}/"))
        .timeout(timeout);
    match token {
        Some(t) if !t.is_empty() => req.header("Authorization", format!("Bearer {t}")),
        _ => req,
    }
}

async fn once_edge(
    origin: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    token: Option<&str>,
    timeout: Duration,
) -> Result<Value, String> {
    let (encoded, ctype) = match body {
        Some(v) => (
            B64.encode(serde_json::to_vec(v).map_err(|e| e.to_string())?),
            "application/json",
        ),
        None => (String::new(), ""),
    };
    let envelope = json!({
        "method": method,
        "path": path,
        "body": encoded,
        "content_type": ctype,
    });
    let url = format!("{origin}/api/edge/request");
    let resp = authed(CLIENT.post(&url).json(&envelope), origin, token, timeout)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    read_body(resp).await
}

async fn once_direct(
    origin: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    token: Option<&str>,
    timeout: Duration,
) -> Result<Value, String> {
    let url = format!("{origin}{path}");
    let builder = match method {
        "POST" => CLIENT.post(&url).json(body.unwrap_or(&json!({}))),
        "PUT" => CLIENT.put(&url).json(body.unwrap_or(&json!({}))),
        "DELETE" => CLIENT.delete(&url),
        _ => CLIENT.get(&url),
    };
    let resp = authed(builder, origin, token, timeout)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    read_body(resp).await
}

/// 先走边缘信封。边缘返回 503 时，对同一地址直连 path。
pub async fn fetch_data(
    origin: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    token: Option<&str>,
    timeout: Duration,
) -> Result<Value, String> {
    match once_edge(origin, method, path, body.as_ref(), token, timeout).await {
        Ok(v) => Ok(v),
        Err(e) if is_http_503(&e) => once_direct(origin, method, path, body.as_ref(), token, timeout).await,
        Err(e) => Err(e),
    }
}

/// 业务请求。边缘 503 时直连；基址本身失效时换国内/国外线路并重试这一次。
pub async fn edge(
    method: &str,
    path: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> Result<Value, String> {
    let started = source::base();
    let timeout = Duration::from_secs(20);
    let attempt = |origin: &str| {
        let origin = origin.to_string();
        let method = method.to_string();
        let path = path.to_string();
        let body = body.clone();
        let token = token.map(|s| s.to_string());
        async move {
            fetch_data(&origin, &method, &path, body, token.as_deref(), timeout).await
        }
    };
    match attempt(&started).await {
        Ok(v) => Ok(v),
        Err(e) if looks_like_dead_origin(&e) => {
            let switched = source::failover_if_needed().await;
            if switched || source::base() != started {
                attempt(&source::base()).await
            } else {
                Err(e)
            }
        }
        Err(e) => Err(e),
    }
}

/// 拉原始字节（图片 / m3u8 / 分片）。
pub async fn fetch_bytes(url: &str) -> Result<(Option<String>, Vec<u8>), String> {
    let url = url.to_string();
    with_retry(|| {
        let url = url.clone();
        async move {
            let origin = source::base();
            let resp = CLIENT
                .get(&url)
                .header("Referer", format!("{origin}/"))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status()));
            }
            let ctype = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let bytes = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
            Ok((ctype, bytes))
        }
    })
    .await
}
