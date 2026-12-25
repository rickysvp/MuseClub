//! 额度取证：把「上游到底给不给额度」这件事逐条打出来。
//!
//! 顺序（拿到就停）：
//!   a. 带真 cookie GET 订阅/设置相关页面，从 HTML + RSC（`self.__next_f.push([1,"…"])`）
//!      载荷里抠 `percentUsed` / `usage` / `quota` / `tier` / `topup` / `subscription`；
//!   b. 从页面 HTML 与 `_next/static` chunk 里正则出 40 位 `Next-Action` id 再 POST
//!      （不再写死 `40e0249e…`）；
//!   c. a/b 都不行时由上层走隐藏 WebView（见 `quota_web`）。
//!
//! 每次尝试都留一条 `Attempt`（URL / HTTP / 字节数 / 命中的键 / 备注），
//! 失败时设置 sheet 要能把具体原因写出来，而不是只说「拿不到」。

use std::time::Duration;

use serde::Serialize;
use url::Url;

use crate::muse::endpoints::MUSE_ORIGIN;
use crate::muse::http::build_fresh_protocol_http_client;
use crate::muse::legacy::extract_muse_subscription_from_text;
use crate::muse::types::QuotaDetail;

/// 候选页面：订阅用量通常在设置/计费页，首页与定价页也可能内联。
const PAGES: [&str; 6] = [
  "/settings/billing",
  "/settings",
  "/account",
  "/upgrade",
  "/",
  "/pricing",
];

/// RSC 里值得记一笔的键。
const QUOTA_KEYS: [&str; 8] = [
  "percentUsed",
  "usage",
  "quota",
  "quotaStatus",
  "tier",
  "topup",
  "subscription",
  "usageRowValueLabel",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
  pub step: String,
  pub url: String,
  pub status: Option<u16>,
  pub bytes: usize,
  /// 响应里出现过的额度相关键（每个键最多记一次）。
  pub keys: Vec<String>,
  /// 找到的额度原文（有就说明这一步成功）。
  pub found: Option<String>,
  pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QuotaHit {
  pub text: Option<String>,
  pub percent: Option<u8>,
  /// 命中的 URL / action id，报告里要说清出处。
  pub source: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Report {
  pub attempts: Vec<Attempt>,
  pub hit: Option<QuotaHit>,
  pub detail: Option<QuotaDetail>,
}

impl Report {
  /// 给设置 sheet 用的一行原因：优先说最后一步的 HTTP / 缺失字段。
  pub fn reason(&self) -> String {
    if self.hit.is_some() {
      return String::new();
    }
    let mut parts = Vec::new();
    for attempt in &self.attempts {
      let status = attempt
        .status
        .map(|s| s.to_string())
        .unwrap_or_else(|| "无响应".to_string());
      let note = attempt.note.clone().unwrap_or_default();
      parts.push(format!(
        "{} {} → {}{}",
        attempt.step,
        attempt.url,
        status,
        if note.is_empty() {
          String::new()
        } else {
          format!("（{note}）")
        }
      ));
    }
    parts.join("；")
  }
}

/// 取证时把响应落盘，方便用 grep 复盘（只在 `MUSE_QUOTA_DUMP` 打开时写）。
fn maybe_dump(name: &str, body: &str) {
  if std::env::var("MUSE_QUOTA_DUMP").is_err() || body.is_empty() {
    return;
  }
  let dir = std::path::Path::new("/tmp/mm-quota-dump");
  let _ = std::fs::create_dir_all(dir);
  let safe: String = name
    .chars()
    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
    .collect();
  let path = dir.join(format!("{safe}.txt"));
  let _ = std::fs::write(path, body);
}

fn keys_in(text: &str) -> Vec<String> {
  QUOTA_KEYS
    .iter()
    .filter(|key| text.contains(**key))
    .map(|key| (*key).to_string())
    .collect()
}

fn page_headers(cookie_header: &str) -> reqwest::header::HeaderMap {
  let mut headers = reqwest::header::HeaderMap::new();
  if let Ok(value) = reqwest::header::HeaderValue::from_str(cookie_header) {
    headers.insert(reqwest::header::COOKIE, value);
  }
  headers.insert(
    reqwest::header::ACCEPT,
    reqwest::header::HeaderValue::from_static("text/html,application/xhtml+xml"),
  );
  headers.insert(
    reqwest::header::REFERER,
    reqwest::header::HeaderValue::from_static("https://muse.ai/"),
  );
  headers
}

/// 从脚本里抠出前端实际调用的 API 端点（`/api/…`）。
fn api_paths_in(js: &str) -> Vec<String> {
  let mut out: Vec<String> = Vec::new();
  let bytes = js.as_bytes();
  let mut i = 0usize;
  while let Some(rel) = js[i..].find("/api/") {
    let start = i + rel;
    let mut end = start;
    while end < bytes.len() {
      let b = bytes[end];
      let ok = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.');
      if !ok {
        break;
      }
      end += 1;
    }
    let path = &js[start..end];
    if path.len() > 6 && path.len() < 90 && !out.iter().any(|p| p == path) {
      out.push(path.to_string());
    }
    i = end.max(start + 5);
  }
  out
}

/// a 步：逐页 GET，从 HTML / RSC 里抠额度。
pub async fn probe_pages(
  proxy_url: Option<&Url>,
  cookie_header: &str,
) -> (Report, Vec<(String, String)>) {
  let mut report = Report::default();
  let mut pages: Vec<(String, String)> = Vec::new();
  let Ok(client) = build_fresh_protocol_http_client(proxy_url, 20) else {
    report.attempts.push(Attempt {
      step: "a".into(),
      url: MUSE_ORIGIN.into(),
      status: None,
      bytes: 0,
      keys: Vec::new(),
      found: None,
      note: Some("出口不可用，客户端没建起来".into()),
    });
    return (report, pages);
  };

  // 6 个页面并发抓（串行要 10s+，首屏等不起）。
  let fetched = futures_util::future::join_all(PAGES.iter().map(|path| {
    let client = client.clone();
    let url = format!("{MUSE_ORIGIN}{path}");
    async move {
      let response = client
        .get(&url)
        .headers(page_headers(cookie_header))
        .send()
        .await;
      (url, response)
    }
  }))
  .await;

  for (url, response) in fetched {
    match response {
      Ok(resp) => {
        let status = resp.status();
        let final_url = resp.url().to_string();
        let body = resp.text().await.unwrap_or_default();
        maybe_dump(&url, &body);
        let found = extract_muse_subscription_from_text(&body);
        let mut attempt = Attempt {
          step: "a".into(),
          url: url.clone(),
          status: Some(status.as_u16()),
          bytes: body.len(),
          keys: keys_in(&body),
          found: found.as_ref().map(|(text, pct, _)| match (text, pct) {
            (Some(t), Some(p)) => format!("{t} · 已用 {p}%"),
            (Some(t), None) => t.clone(),
            (None, Some(p)) => format!("已用 {p}%"),
            (None, None) => "有订阅段但没额度字段".into(),
          }),
          note: if final_url != url {
            Some(format!("跟随到 {final_url}"))
          } else {
            None
          },
        };
        if !status.is_success() {
          attempt.note = Some(match attempt.note {
            Some(extra) => format!("HTTP {} · {extra}", status.as_u16()),
            None => format!("HTTP {}", status.as_u16()),
          });
        }
        report.attempts.push(attempt);
        if let Some((text, percent, detail)) = found {
          report.hit = Some(QuotaHit {
            text,
            percent,
            source: format!("GET {url}（RSC 载荷）"),
          });
          report.detail = Some(detail);
          return (report, pages);
        }
        pages.push((url, body));
      }
      Err(err) => {
        report.attempts.push(Attempt {
          step: "a".into(),
          url: url.clone(),
          status: None,
          bytes: 0,
          keys: Vec::new(),
          found: None,
          note: Some(crate::muse::http::format_reqwest_error(&err)),
        });
        pages.push((url, String::new()));
      }
    }
  }
  (report, pages)
}

/// a2：直接 GET 脚本里出现过的 `/api/...` 端点。实测都不带额度，保留为「试过」的证据。
async fn probe_api_paths(
  client: &reqwest::Client,
  cookie_header: &str,
  api_paths: &[String],
  report: &mut Report,
) -> bool {
  for path in api_paths.iter().take(8) {
    if path.contains("/session/start") {
      continue;
    }
    let url = format!("{MUSE_ORIGIN}{path}");
    let Ok(resp) = client
      .get(&url)
      .headers(crate::muse::legacy::muse_headers_for_quota(cookie_header))
      .send()
      .await
    else {
      continue;
    };
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let found = extract_muse_subscription_from_text(&body);
    report.attempts.push(Attempt {
      step: "a2".into(),
      url: url.clone(),
      status: Some(status.as_u16()),
      bytes: body.len(),
      keys: keys_in(&body),
      found: found
        .as_ref()
        .and_then(|(t, p, _)| t.clone().or_else(|| p.map(|p| format!("已用 {p}%")))),
      note: None,
    });
    if let Some((text_value, percent, detail)) = found {
      report.hit = Some(QuotaHit {
        text: text_value,
        percent,
        source: format!("GET {path}"),
      });
      report.detail = Some(detail);
      return true;
    }
  }
  false
}

/// 从一个脚本正文里挖 Next server references：`createServerReference("<id>", …, "<name>")`。
/// 站点是 hatch/Turbopack 构建，额度那两个 action 就是靠这个方式挂在客户端上的。
fn server_references(js: &str) -> Vec<(String, String)> {
  let mut out: Vec<(String, String)> = Vec::new();
  let mut from = 0usize;
  while let Some(rel) = js[from..].find("createServerReference") {
    let idx = from + rel;
    // 调用形态有两种：`createServerReference("id",…)` 和 `(0,b.createServerReference)("id",…)`，
    // 所以不假设左括号位置，只从名字后面找第一个引号包着的 40 位 hex。
    let probe_end = (idx + 60).min(js.len());
    let window = &js[idx..probe_end];
    let Some(quote_rel) = window.find(['"', '\'']) else {
      from = idx + 1;
      continue;
    };
    let quote = window.as_bytes()[quote_rel] as char;
    let rest = &js[idx + quote_rel + 1..];
    // 这台 build 的 server reference 是 42 位 hex（比 Next 文档里的 40 位多两位），
    // 所以按「至少 40 位、全是 hex」取，不能死认 40。
    let id: String = rest
      .chars()
      .take(64)
      .take_while(|c| c.is_ascii_hexdigit())
      .collect();
    let is_hex = id.len() >= 40;
    if !is_hex {
      from = idx + 1;
      continue;
    }
    // 名字在同一个调用尾部："fetchSubscriptionAction"
    let tail_end = (idx + 520).min(js.len());
    let tail = &js[idx..tail_end];
    let mut name = String::new();
    if let Some(pos) = tail.find("Action") {
      let cut = &tail[..pos + 6];
      let start = cut
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .map(|p| p + 1)
        .unwrap_or(0);
      name = cut[start..].to_string();
    }
    let _ = quote;
    out.push((id, name));
    from = idx + 1;
  }
  out
}

/// b 步：从页面 HTML 与 chunk 里动态挖 Next-Action id，用它 POST 额度 action。
///
/// 关键：id 是从当期脚本里 `createServerReference("<id>", …, "fetchSubscriptionAction")`
/// 现抓的，不写死；写死的那串（40e0249e…）上游早已换成 409。
pub async fn probe_actions(
  proxy_url: Option<&Url>,
  cookie_header: &str,
  pages: &[(String, String)],
  report: &mut Report,
) {
  let Ok(client) = build_fresh_protocol_http_client(proxy_url, 20) else {
    return;
  };

  let mut script_paths: Vec<String> = Vec::new();
  for (_, body) in pages {
    for marker in ["/_next/static/", "/static/immutable/"] {
      let mut rest = body.as_str();
      while let Some(idx) = rest.find(marker) {
        let sub = &rest[idx..];
        let Some(end) = sub.find(['"', '\'', ' ', ')']) else {
          break;
        };
        let path = sub[..end].to_string();
        if path.ends_with(".js") && !script_paths.contains(&path) {
          script_paths.push(path);
        }
        rest = &sub[end..];
      }
    }
  }
  script_paths.truncate(300);

  let mut refs: Vec<(String, String)> = Vec::new();
  let mut api_paths: Vec<String> = Vec::new();
  // 额度那个 action 在懒加载的 billing 模块里，位置靠后，所以批量并发抓、找到就停。
  for batch in script_paths.chunks(12) {
    let fetched = futures_util::future::join_all(batch.iter().map(|path| {
      let client = client.clone();
      let url = format!("{MUSE_ORIGIN}{path}");
      async move { client.get(&url).send().await.ok()?.text().await.ok() }
    }))
    .await;
    for body in fetched.into_iter().flatten() {
      for (id, name) in server_references(&body) {
        if !refs.iter().any(|(i, _)| i == &id) {
          refs.push((id, name));
        }
      }
      for found in api_paths_in(&body) {
        if !api_paths.contains(&found) {
          api_paths.push(found);
        }
      }
    }
    if refs
      .iter()
      .any(|(_, name)| name.contains("Subscription") || name.contains("subscription"))
    {
      break;
    }
  }
  // 订阅那个 action 优先，其次名字里带 Action 的（可能是改名了）
  refs.sort_by_key(|(_, name)| {
    if name.contains("Subscription") || name.contains("subscription") {
      0
    } else if name.ends_with("Action") {
      1
    } else {
      2
    }
  });
  eprintln!(
    "[muse-quota] chunk {} 个、server reference {} 个、/api 端点 {} 个：{}",
    script_paths.len(),
    refs.len(),
    api_paths.len(),
    refs
      .iter()
      .take(6)
      .map(|(id, name)| format!("{name}={id}"))
      .collect::<Vec<_>>()
      .join(" ")
  );

  // a2（GET 前端用的那些 JSON 端点）放在 POST 之后：实测它必空，别挡在正路上。
  if probe_api_paths(&client, cookie_header, &api_paths, &mut *report).await {
    return;
  }

  let bodies: [&str; 2] = ["[{\"includeAgreement\":true}]", "[{}]"];
  let mut tried = 0usize;
  for (id, name) in refs.iter() {
    for body in bodies {
      if tried >= 12 {
        break;
      }
      tried += 1;
      let mut headers = crate::muse::legacy::muse_headers_for_quota(cookie_header);
      headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static("text/x-component"),
      );
      headers.insert(
        reqwest::header::HeaderName::from_static("next-action"),
        reqwest::header::HeaderValue::from_str(id).unwrap_or_else(|_| {
          reqwest::header::HeaderValue::from_static("0000000000000000000000000000000000000000")
        }),
      );
      let resp = client
        .post(format!("{MUSE_ORIGIN}/"))
        .headers(headers)
        .header(
          reqwest::header::CONTENT_TYPE,
          reqwest::header::HeaderValue::from_static("text/plain;charset=UTF-8"),
        )
        .body(body.to_string())
        .send()
        .await;
      let Ok(resp) = resp else { continue };
      let status = resp.status();
      let text = resp.text().await.unwrap_or_default();
      maybe_dump(&format!("{MUSE_ORIGIN}/__action_{id}"), &text);
      let found = extract_muse_subscription_from_text(&text);
      let hit_text = found
        .as_ref()
        .and_then(|(t, p, _)| t.clone().or_else(|| p.map(|p| format!("已用 {p}%"))));
      report.attempts.push(Attempt {
        step: "b".into(),
        url: format!("POST {MUSE_ORIGIN}/ Next-Action={id} ({name})"),
        status: Some(status.as_u16()),
        bytes: text.len(),
        keys: keys_in(&text),
        found: hit_text.clone(),
        note: Some(format!("body={body}")),
      });
      eprintln!(
        "[muse-quota] step=b action={name} HTTP={status} 字节={}",
        text.len()
      );
      if let Some((text_value, percent, detail)) = found {
        set_cached_action(id);
        report.hit = Some(QuotaHit {
          text: text_value,
          percent,
          source: format!("POST {MUSE_ORIGIN}/ Next-Action={id} ({name})"),
        });
        report.detail = Some(detail);
        return;
      }
    }
    if tried >= 12 {
      break;
    }
  }
  report.attempts.push(Attempt {
    step: "b".into(),
    url: format!(
      "POST {MUSE_ORIGIN}/（server reference 共 {} 个）",
      refs.len()
    ),
    status: None,
    bytes: 0,
    keys: Vec::new(),
    found: None,
    note: Some("没有 action 返回额度字段".to_string()),
  });
}

/// Noise 一元通道的候选路由（`/api/session/list` 证明通道可用，额度则逐条试）。
const NOISE_PATHS: [&str; 8] = [
  "/api/subscription",
  "/api/usage",
  "/api/quota",
  "/api/account",
  "/api/hatch/subscription",
  "/api/hatch/usage",
  "/api/billing/subscription",
  "/api/limits",
];

/// a3：顺着 Noise 一元通道直接问上游要 JSON（最像真，也最省事）。
pub async fn probe_noise(
  account_uuid: &str,
  proxy_url: Option<&Url>,
  cookie_header: &str,
  report: &mut Report,
) {
  let Ok(client) = build_fresh_protocol_http_client(proxy_url, 20) else {
    return;
  };
  // 上游的 Noise WS 偶尔 502（和会话列表抢连接时尤其明显），重试几次再判定。
  let mut connected = None;
  let mut last_note = String::from("通道没建起来");
  for attempt in 0..3u8 {
    match crate::muse::legacy::connect_muse_noise(&client, account_uuid, proxy_url, cookie_header)
      .await
    {
      crate::muse::types::ProtocolOutcome::Ok(conn) => {
        connected = Some(conn);
        break;
      }
      other => {
        last_note = match other {
          crate::muse::types::ProtocolOutcome::NeedsAuth(msg) => format!("需要重新登录: {msg}"),
          crate::muse::types::ProtocolOutcome::FallbackWebView(msg) => {
            format!("需要回退 WebView: {msg}")
          }
          crate::muse::types::ProtocolOutcome::NeedsApproval { .. } => "通道要求审批".to_string(),
          crate::muse::types::ProtocolOutcome::Ok(_) => "通道异常".to_string(),
        };
        if attempt < 2 {
          tokio::time::sleep(Duration::from_millis(1200)).await;
        }
      }
    }
  }
  let Some(mut conn) = connected else {
    report.attempts.push(Attempt {
      step: "a3".into(),
      url: "Noise 通道".into(),
      status: None,
      bytes: 0,
      keys: Vec::new(),
      found: None,
      note: Some(last_note),
    });
    return;
  };
  for path in NOISE_PATHS {
    match conn
      .unary_json(0, "GET", path, &[], Duration::from_secs(12))
      .await
    {
      Ok((status, value)) => {
        let text = value.to_string();
        let found = extract_muse_subscription_from_text(&text);
        report.attempts.push(Attempt {
          step: "a3".into(),
          url: format!("Noise GET {path}"),
          status: Some(u16::try_from(status).unwrap_or(0)),
          bytes: text.len(),
          keys: keys_in(&text),
          found: found
            .as_ref()
            .and_then(|(t, p, _)| t.clone().or_else(|| p.map(|p| format!("已用 {p}%")))),
          note: if status >= 400 {
            Some(text.chars().take(160).collect())
          } else {
            None
          },
        });
        if let Some((text_value, percent, detail)) = found {
          report.hit = Some(QuotaHit {
            text: text_value,
            percent,
            source: format!("Noise GET {path}"),
          });
          report.detail = Some(detail);
          return;
        }
      }
      Err(err) => {
        report.attempts.push(Attempt {
          step: "a3".into(),
          url: format!("Noise GET {path}"),
          status: None,
          bytes: 0,
          keys: Vec::new(),
          found: None,
          note: Some(err.chars().take(160).collect()),
        });
      }
    }
  }
}

/// 上次发现到的订阅 action id（进程内缓存，省下每次刷状态都去翻 80 个 chunk）。
static CACHED_ACTION: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
  std::sync::OnceLock::new();

fn cached_action() -> Option<String> {
  CACHED_ACTION
    .get_or_init(|| std::sync::Mutex::new(None))
    .lock()
    .ok()
    .and_then(|guard| guard.clone())
}

fn set_cached_action(id: &str) {
  if let Ok(mut guard) = CACHED_ACTION
    .get_or_init(|| std::sync::Mutex::new(None))
    .lock()
  {
    *guard = Some(id.to_string());
  }
}

/// 直接用某个 action id 取一次订阅（b 步的主路径）。
async fn post_action(
  proxy_url: Option<&Url>,
  cookie_header: &str,
  id: &str,
  report: &mut Report,
  step: &str,
) -> bool {
  let Ok(client) = build_fresh_protocol_http_client(proxy_url, 20) else {
    return false;
  };
  let mut headers = crate::muse::legacy::muse_headers_for_quota(cookie_header);
  headers.insert(
    reqwest::header::ACCEPT,
    reqwest::header::HeaderValue::from_static("text/x-component"),
  );
  if let Ok(value) = reqwest::header::HeaderValue::from_str(id) {
    headers.insert(
      reqwest::header::HeaderName::from_static("next-action"),
      value,
    );
  }
  let resp = client
    .post(format!("{MUSE_ORIGIN}/"))
    .headers(headers)
    .header(
      reqwest::header::CONTENT_TYPE,
      reqwest::header::HeaderValue::from_static("text/plain;charset=UTF-8"),
    )
    .body("[{\"includeAgreement\":true}]".to_string())
    .send()
    .await;
  let Ok(resp) = resp else { return false };
  let status = resp.status();
  let text = resp.text().await.unwrap_or_default();
  maybe_dump(&format!("{MUSE_ORIGIN}/__action_{id}"), &text);
  let found = extract_muse_subscription_from_text(&text);
  let hit_text = found
    .as_ref()
    .and_then(|(t, p, _)| t.clone().or_else(|| p.map(|p| format!("已用 {p}%"))));
  report.attempts.push(Attempt {
    step: step.into(),
    url: format!("POST {MUSE_ORIGIN}/ Next-Action={id}"),
    status: Some(status.as_u16()),
    bytes: text.len(),
    keys: keys_in(&text),
    found: hit_text,
    note: None,
  });
  if let Some((text_value, percent, detail)) = found {
    report.hit = Some(QuotaHit {
      text: text_value,
      percent,
      source: format!("POST {MUSE_ORIGIN}/ Next-Action={id}"),
    });
    report.detail = Some(detail);
    return true;
  }
  false
}

pub async fn probe(account_uuid: &str, proxy_url: Option<&Url>, cookie_header: &str) -> Report {
  maybe_dump("_cookie_header", cookie_header);
  let started = std::time::Instant::now();
  let mut report = Report::default();

  // b（快路径）：进程内已经发现过订阅 action，先用它，省一次全量扫 chunk。
  if let Some(id) = cached_action() {
    if post_action(proxy_url, cookie_header, &id, &mut report, "b").await {
      eprintln!(
        "[muse-quota] 缓存 action 命中，用时 {:?}",
        started.elapsed()
      );
      log_attempts(&report);
      return report;
    }
  }

  // a：带真 cookie GET 订阅/设置页，从 HTML + RSC 载荷里抠额度字段。
  let (page_report, pages) = probe_pages(proxy_url, cookie_header).await;
  eprintln!("[muse-quota] 阶段 a 用时 {:?}", started.elapsed());
  report.attempts.extend(page_report.attempts);
  report.hit = page_report.hit;
  report.detail = page_report.detail;

  // b：从页面与 chunk 里动态挖 `createServerReference` 的 id 再 POST（不写死）。
  if report.hit.is_none() {
    probe_actions(proxy_url, cookie_header, &pages, &mut report).await;
    eprintln!("[muse-quota] 阶段 b 用时 {:?}", started.elapsed());
  }

  // a3：Noise 一元通道兜底。
  if report.hit.is_none() {
    probe_noise(account_uuid, proxy_url, cookie_header, &mut report).await;
  }

  eprintln!("[muse-quota] 总用时 {:?}", started.elapsed());
  log_attempts(&report);
  report
}

fn log_attempts(report: &Report) {
  for attempt in &report.attempts {
    eprintln!(
      "[muse-quota] step={} {} HTTP={:?} {}B keys=[{}] found={:?} note={:?}",
      attempt.step,
      attempt.url,
      attempt.status,
      attempt.bytes,
      attempt.keys.join(","),
      attempt.found,
      attempt.note
    );
  }
  if let Some(hit) = &report.hit {
    eprintln!(
      "[muse-quota] 命中 {} → 原文={:?} 百分比={:?}",
      hit.source, hit.text, hit.percent
    );
  }
}
