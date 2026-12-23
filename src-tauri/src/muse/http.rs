//! 协议层的 HTTP 客户端。
//!
//! 与「叠号」里的 `protocol_client.rs` 的区别（这是重写，不是移植）：
//!
//! - **不读系统代理**：出口只有账号自己那一条（避免「同一个账号混用直连 + 代理」）。
//! - **不做本地端口转发桥**：socks5h / http CONNECT 由 `reqwest` / `net::egress` 直接完成。
//! - **不做动态轮换池**：出口必须 sticky。
//! - **fail-closed**：没有出口就报错，绝不悄悄直连。
//!
//! 移植过来的纯函数（媒体分类、Markdown 附件提取、首方域名判定）保持行为不变。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;

use super::endpoints::CHROME_UA;
use super::types::{GroupMediaAttachment, ProviderId};
use crate::net::egress::direct_allowed;

static CLIENT_CACHE: OnceLock<Mutex<HashMap<(String, u64), reqwest::Client>>> = OnceLock::new();

fn builder() -> reqwest::ClientBuilder {
  reqwest::Client::builder()
}

/// 新建一个客户端。`proxy == None` 时只有开发开关放行，否则直接失败。
pub fn build_fresh_protocol_http_client(
  proxy_url: Option<&url::Url>,
  timeout_secs: u64,
) -> Result<reqwest::Client, String> {
  let mut b = builder()
    .user_agent(CHROME_UA)
    .connect_timeout(Duration::from_secs(10))
    .timeout(Duration::from_secs(timeout_secs))
    .pool_idle_timeout(Duration::from_secs(30))
    .pool_max_idle_per_host(4)
    .tcp_keepalive(Duration::from_secs(30));

  match proxy_url {
    Some(url) => {
      let proxy =
        reqwest::Proxy::all(url.as_str()).map_err(|e| format!("构造出口代理失败: {e}"))?;
      b = b.proxy(proxy);
    }
    None => {
      if !direct_allowed() {
        return Err(
          "未配置出口代理，协议客户端拒绝创建（fail-closed，参见 net::egress）".to_string(),
        );
      }
      b = b.no_proxy();
    }
  }

  b.build()
    .map_err(|e| format!("初始化协议 HTTP 客户端失败: {e}"))
}

/// 带缓存的客户端：同一出口 + 同一超时复用连接池。
pub fn build_protocol_http_client(
  proxy_url: Option<&url::Url>,
  timeout_secs: u64,
) -> Result<reqwest::Client, String> {
  let Some(url) = proxy_url else {
    return build_fresh_protocol_http_client(None, timeout_secs);
  };
  let cache_key = (url.as_str().to_string(), timeout_secs);
  let cache = CLIENT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
  if let Ok(guard) = cache.lock() {
    if let Some(existing) = guard.get(&cache_key) {
      return Ok(existing.clone());
    }
  }

  let built = build_fresh_protocol_http_client(Some(url), timeout_secs)?;
  if let Ok(mut guard) = cache.lock() {
    if guard.len() > 32 {
      guard.retain(|(_, t), _| *t == timeout_secs);
    }
    guard.insert(cache_key, built.clone());
  }
  Ok(built)
}

/// 出口变化时把该出口的池子清掉（只影响这一条出口，不碰别人的）。
pub fn evict_protocol_http_client(proxy_url: Option<&url::Url>) {
  let Some(url) = proxy_url else {
    return;
  };
  if let Some(cache) = CLIENT_CACHE.get() {
    if let Ok(mut guard) = cache.lock() {
      guard.retain(|(k, _), _| k != url.as_str());
    }
  }
}

pub fn classify_transport_hint(
  chain: &str,
  is_timeout: bool,
  is_connect: bool,
) -> Option<&'static str> {
  let lower = chain.to_ascii_lowercase();
  if lower.contains("503") || lower.contains("tunnel") {
    Some("出口隧道不可用，请检查代理节点")
  } else if lower.contains("407") {
    Some("代理认证失败 (HTTP 407)")
  } else if is_timeout || lower.contains("timed out") || lower.contains("timeout") {
    Some("连接超时")
  } else if is_connect {
    Some("网络连接失败，请检查出口代理")
  } else {
    None
  }
}

pub fn format_reqwest_error(err: &reqwest::Error) -> String {
  use std::error::Error as _;
  let mut parts = vec![err.to_string()];
  let mut cur = err.source();
  while let Some(src) = cur {
    let s = src.to_string();
    if !parts.last().is_some_and(|p| p == &s) {
      parts.push(s);
    }
    cur = src.source();
  }
  let chain = parts.join(": ");
  match classify_transport_hint(&chain, err.is_timeout(), err.is_connect()) {
    Some(hint) => format!("{hint} ({chain})"),
    None => chain,
  }
}

fn extract_url_path_lower(url: &str) -> String {
  let no_frag = url.split('#').next().unwrap_or(url);
  let no_query = no_frag.split('?').next().unwrap_or(no_frag);
  no_query.trim().to_ascii_lowercase()
}

fn has_any_ext(s: &str, exts: &[&str]) -> bool {
  exts.iter().any(|ext| s.ends_with(ext))
}

const IMAGE_EXTS: &[&str] = &[
  ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".svg", ".avif", ".heic", ".heif", ".ico",
];
const VIDEO_EXTS: &[&str] = &[".mp4", ".webm", ".mov", ".m4v", ".mkv", ".avi"];
const AUDIO_EXTS: &[&str] = &[".mp3", ".wav", ".ogg", ".m4a", ".aac", ".flac", ".opus"];
const DOC_EXTS: &[&str] = &[
  ".txt",
  ".md",
  ".markdown",
  ".pdf",
  ".doc",
  ".docx",
  ".xls",
  ".xlsx",
  ".ppt",
  ".pptx",
  ".csv",
  ".tsv",
  ".json",
  ".xml",
  ".yaml",
  ".yml",
  ".log",
  ".html",
  ".htm",
  ".py",
  ".rs",
  ".ts",
  ".js",
  ".tsx",
  ".jsx",
  ".css",
  ".sql",
  ".sh",
  ".toml",
  ".ini",
  ".conf",
  ".rtf",
];
const ARCHIVE_EXTS: &[&str] = &[
  ".zip", ".tar", ".gz", ".tgz", ".7z", ".rar", ".dmg", ".exe", ".apk", ".ipa",
];

pub fn classify_media_kind(url: &str, mime: Option<&str>, name: Option<&str>) -> &'static str {
  if let Some(m) = mime.map(str::trim).filter(|s| !s.is_empty()) {
    let low = m.to_ascii_lowercase();
    if low.starts_with("image/") {
      return "image";
    }
    if low.starts_with("video/") {
      return "video";
    }
    if low.starts_with("audio/") {
      return "audio";
    }
    if low.starts_with("text/")
      || low.contains("pdf")
      || low.contains("json")
      || low.contains("xml")
      || low.contains("yaml")
      || low.contains("csv")
      || low.contains("word")
      || low.contains("document")
      || low.contains("spreadsheet")
      || low.contains("excel")
      || low.contains("presentation")
      || low.contains("powerpoint")
      || low.contains("msword")
    {
      return "document";
    }
  }

  let url_low = url.trim().to_ascii_lowercase();
  if url_low.starts_with("data:image/") {
    return "image";
  }
  if url_low.starts_with("data:video/") {
    return "video";
  }
  if url_low.starts_with("data:audio/") {
    return "audio";
  }
  if url_low.starts_with("data:text/") || url_low.starts_with("data:application/pdf") {
    return "document";
  }

  let name_low = name
    .map(|s| s.trim().to_ascii_lowercase())
    .unwrap_or_default();
  let path_low = extract_url_path_lower(url);

  for cand in [name_low.as_str(), path_low.as_str()] {
    if has_any_ext(cand, IMAGE_EXTS) {
      return "image";
    }
    if has_any_ext(cand, VIDEO_EXTS) {
      return "video";
    }
    if has_any_ext(cand, AUDIO_EXTS) {
      return "audio";
    }
    if has_any_ext(cand, DOC_EXTS) {
      return "document";
    }
    if has_any_ext(cand, ARCHIVE_EXTS) {
      return "file";
    }
  }
  "file"
}

fn looks_like_link_media_url(url: &str, name: &str) -> bool {
  let path_low = extract_url_path_lower(url);
  let name_low = name.trim().to_ascii_lowercase();
  let url_low = url.trim().to_ascii_lowercase();
  if has_any_ext(&path_low, IMAGE_EXTS)
    || has_any_ext(&path_low, VIDEO_EXTS)
    || has_any_ext(&path_low, AUDIO_EXTS)
    || has_any_ext(&path_low, DOC_EXTS)
    || has_any_ext(&path_low, ARCHIVE_EXTS)
    || has_any_ext(&name_low, IMAGE_EXTS)
    || has_any_ext(&name_low, VIDEO_EXTS)
    || has_any_ext(&name_low, AUDIO_EXTS)
    || has_any_ext(&name_low, DOC_EXTS)
    || has_any_ext(&name_low, ARCHIVE_EXTS)
  {
    return true;
  }
  url_low.contains("/download")
    || url_low.contains("response-content-disposition=attachment")
    || url_low.contains("content-disposition=attachment")
    || url_low.contains("download=1")
    || url_low.contains("download=true")
}

/// 从 Markdown 里抽出可下载/可预览的附件（行为与旧实现一致，含去重）。
pub fn extract_markdown_media(text: &str) -> Vec<GroupMediaAttachment> {
  let mut out = Vec::new();
  let mut seen = std::collections::HashSet::new();
  let bytes = text.as_bytes();
  let mut i = 0usize;
  while i + 3 < bytes.len() {
    let is_image_syntax = bytes[i] == b'!' && bytes[i + 1] == b'[';
    let is_link_syntax = bytes[i] == b'[' && (i == 0 || bytes[i - 1] != b'!');
    if is_image_syntax || is_link_syntax {
      let label_start = if is_image_syntax { i + 2 } else { i + 1 };
      if let Some(close_bracket) = text[label_start..].find("](") {
        let label = text[label_start..label_start + close_bracket].trim();
        if label.contains('\n') {
          i += 1;
          continue;
        }
        let url_start = label_start + close_bracket + 2;
        if let Some(close_paren) = text[url_start..].find(')') {
          let raw_target = text[url_start..url_start + close_paren].trim();
          let url = raw_target
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(['<', '>']);
          let allowed_scheme = url.starts_with("https://")
            || url.starts_with("http://")
            || (is_image_syntax && url.starts_with("data:image/"));
          let keep = allowed_scheme && (is_image_syntax || looks_like_link_media_url(url, label));
          if keep && seen.insert(url.to_string()) {
            let inferred_kind =
              classify_media_kind(url, None, if label.is_empty() { None } else { Some(label) });
            let kind = if is_image_syntax && inferred_kind == "file" {
              "image"
            } else {
              inferred_kind
            };
            out.push(GroupMediaAttachment {
              kind: kind.to_string(),
              url: url.to_string(),
              mime_type: None,
              name: if label.is_empty() {
                None
              } else {
                Some(label.to_string())
              },
              local_path: None,
              text_preview: None,
              size_bytes: None,
              sync_blob_sha256: None,
            });
          }
          i = url_start + close_paren + 1;
          continue;
        }
      }
    }
    i += 1;
  }
  out
}

/// 首方媒体域名：只有这些域名才允许带 cookie 去取（避免 cookie 泄漏给第三方）。
pub fn is_provider_first_party_media_url(provider_id: &ProviderId, raw: &str) -> bool {
  let Ok(parsed) = url::Url::parse(raw.trim()) else {
    return false;
  };
  if parsed.scheme() != "https" {
    return false;
  }
  if parsed.port().is_some() || !parsed.username().is_empty() || parsed.password().is_some() {
    return false;
  }
  let Some(host) = parsed
    .host_str()
    .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
  else {
    return false;
  };
  let domains: &[&str] = match provider_id.as_str() {
    "muse" => &["muse.ai", "hatch.ai"],
    _ => &[],
  };
  domains
    .iter()
    .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// 取媒体并转成 data URL（Task 0 的简化版：单跳、无 DNS 固定、无重定向跟随）。
pub async fn fetch_media_as_data_url(
  proxy_url: Option<&url::Url>,
  provider_id: &ProviderId,
  cookie_header: &str,
  media_url: &str,
  fallback_mime: &str,
  max_bytes: usize,
) -> Option<String> {
  let parsed = url::Url::parse(media_url.trim()).ok()?;
  if !matches!(parsed.scheme(), "http" | "https") {
    return None;
  }
  let client = build_fresh_protocol_http_client(proxy_url, 30).ok()?;
  let mut request = client.get(parsed.clone());
  if is_provider_first_party_media_url(provider_id, media_url) && !cookie_header.trim().is_empty() {
    request = request.header(reqwest::header::COOKIE, cookie_header);
  }
  let mut resp = request.send().await.ok()?;
  if !resp.status().is_success() {
    return None;
  }
  if resp
    .content_length()
    .is_some_and(|len| len > max_bytes as u64)
  {
    return None;
  }
  let content_type = resp
    .headers()
    .get(reqwest::header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .map(|s| s.split(';').next().unwrap_or(s).trim().to_string())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| fallback_mime.to_string());

  let mut bytes = Vec::new();
  while let Some(chunk) = resp.chunk().await.ok()? {
    if bytes.len().saturating_add(chunk.len()) > max_bytes {
      return None;
    }
    bytes.extend_from_slice(&chunk);
  }
  if bytes.is_empty() {
    return None;
  }
  let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
  Some(format!("data:{content_type};base64,{b64}"))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn extract_markdown_media_deduplicates_and_classifies() {
    let md = "看图 ![img](https://cdn.example.com/a.png) 和 ![vid](https://cdn.example.com/b.mp4) 以及文档 [report.txt](https://cdn.example.com/report.txt) [总结.pdf](https://cdn.example.com/download?id=9) 普通链接 [官网](https://example.com/home) 以及重复 ![dup](https://cdn.example.com/a.png)";
    let list = extract_markdown_media(md);
    assert_eq!(list.len(), 4);
    assert_eq!(list[0].kind, "image");
    assert_eq!(list[1].kind, "video");
    assert_eq!(list[2].kind, "document");
    assert_eq!(list[3].name.as_deref(), Some("总结.pdf"));
  }

  #[test]
  fn first_party_is_scoped_to_muse_domains() {
    let muse = ProviderId::muse();
    assert!(is_provider_first_party_media_url(
      &muse,
      "https://cdn.muse.ai/a.png"
    ));
    assert!(!is_provider_first_party_media_url(
      &muse,
      "https://evil.example.com/a.png"
    ));
    assert!(!is_provider_first_party_media_url(
      &muse,
      "http://muse.ai/a.png"
    ));
  }

  #[test]
  fn client_builder_accepts_a_proxy() {
    let proxy = url::Url::parse("socks5h://user:pass@127.0.0.1:1080").unwrap();
    assert!(build_fresh_protocol_http_client(Some(&proxy), 5).is_ok());
  }

  #[test]
  fn client_builder_fails_closed_without_proxy() {
    // 无出口时的行为由 `net::egress::direct_denied_reason` 决定，那里已单独测；
    // 这里只在「开发开关未开」时断言客户端不会被造出来。
    if crate::net::egress::direct_allowed() {
      return;
    }
    assert!(build_fresh_protocol_http_client(None, 5).is_err());
  }
}
