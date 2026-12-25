//! 账号头像：只认真实头像，拿不到就什么都不画。
//!
//! 三条路按顺序试，拿到即停：
//!   a. 带真 cookie GET `/`、`/settings`、`/account`，在 HTML / RSC 里找头像 URL
//!      （`avatar(Url)?`、`profileImage`、`imageUrl`、`picture`、`photo`、`cdn…/user`）；
//!   b. `/api/auth/check`、`/api/session/list` 这些 JSON 返回体里的头像字段
//!      （上游对未知路径一律回 SPA HTML，所以这里必须校验 `Content-Type` 是 json 才解析）；
//!   c. 复用这个账号登录时那份 `WKWebsiteDataStore`，开一个屏幕外 WKWebView 载
//!      `https://muse.ai/`，等页面跑完 JS 后 eval 读 DOM 图片 / `performance` 里的图片请求 /
//!      `localStorage` 里的头像键。
//!
//! 候选 URL 一律「先校验再落盘」：`200` + `Content-Type: image/*`，写到
//! `~/Library/Application Support/com.rickylau.musemanager/avatars/<account_id>.<ext>`。
//! 三路都空 → `path = None`，UI 不画任何占位（不许字母/方块/渐变）。

use std::path::PathBuf;

use serde::Serialize;

/// 每条路都留痕：设置 sheet 要能原样写出「头像：未取到（a/b/c 各自结果）」。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarAttempt {
  pub step: String,
  pub status: Option<u16>,
  pub bytes: usize,
  pub url: String,
  pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarReport {
  pub account_id: String,
  /// 最终用的头像 URL（上游原始地址）。
  pub url: Option<String>,
  /// 落盘的绝对路径。
  pub path: Option<String>,
  pub bytes: usize,
  pub mime: Option<String>,
  /// 哪条路给的：`a:page` / `b:api` / `c:webview`。
  pub source: Option<String>,
  pub attempts: Vec<AvatarAttempt>,
}

impl AvatarReport {
  fn push(
    &mut self,
    step: impl Into<String>,
    status: Option<u16>,
    bytes: usize,
    url: impl Into<String>,
    note: Option<String>,
  ) {
    self.attempts.push(AvatarAttempt {
      step: step.into(),
      status,
      bytes,
      url: url.into(),
      note,
    });
  }

  /// 给设置 sheet 用的一行结论。
  pub fn summary(&self) -> String {
    match (&self.path, &self.url) {
      (Some(_), Some(url)) => format!(
        "已取到（{}，{}B）{url}",
        self.source.clone().unwrap_or_else(|| "-".into()),
        self.bytes
      ),
      _ => {
        let a = self
          .attempts
          .iter()
          .filter(|x| x.step.starts_with('a'))
          .count();
        let b = self
          .attempts
          .iter()
          .filter(|x| x.step.starts_with('b'))
          .count();
        let c: Vec<_> = self
          .attempts
          .iter()
          .filter(|x| x.step.starts_with('c'))
          .collect();
        let cnote = c
          .first()
          .map(|x| x.note.clone().unwrap_or_default())
          .unwrap_or_else(|| "未执行".into());
        format!("未取到（a:{a} 个请求无头像字段 · b:{b} 个接口无头像字段 · c:{cnote}）")
      }
    }
  }
}

/// 页面 / JSON 里挑候选：只在「头像类键」附近取 https 串，不瞎猜整页图片。
fn urls_in(text: &str) -> Vec<(String, &'static str)> {
  const KEYS: [&str; 8] = [
    "\"avatarUrl\"",
    "\"avatar_url\"",
    "\"avatar\"",
    "\"profileImage\"",
    "\"profile_image\"",
    "\"imageUrl\"",
    "\"picture\"",
    "\"photo\"",
  ];
  let mut out: Vec<(String, &'static str)> = Vec::new();
  for key in KEYS {
    let mut from = 0usize;
    while let Some(pos) = text[from..].find(key) {
      let at = from + pos;
      from = at + key.len();
      // 键后面 240 字符内找第一个 https:// 引号串。
      let tail_start = at + key.len();
      let tail_end = (tail_start + 240).min(text.len());
      let tail = &text[tail_start..tail_end];
      if let Some(idx) = tail.find("https://") {
        let rest = &tail[idx..];
        if let Some(end) = rest.find('"') {
          let url = rest[..end].to_string();
          if !url.is_empty() && !out.iter().any(|(u, _)| *u == url) {
            out.push((url, "avatar-field"));
          }
        }
      }
    }
  }
  out
}

fn ext_for(mime: &str, url: &str) -> &'static str {
  if mime.contains("png") {
    return "png";
  }
  if mime.contains("webp") {
    return "webp";
  }
  if mime.contains("gif") {
    return "gif";
  }
  if mime.contains("jpeg") || mime.contains("jpg") {
    return "jpg";
  }
  // 上游经常给 `image/*;charset=…` 或干脆 `application/octet-stream`：退回看扩展名。
  let lower = url.to_lowercase();
  if lower.contains(".png") {
    "png"
  } else if lower.contains(".webp") {
    "webp"
  } else if lower.contains(".gif") {
    "gif"
  } else {
    "jpg"
  }
}

/// 校验 + 落盘。只有 `200` 且 `Content-Type: image/*`（或带 image magic）才算数。
async fn fetch_and_store(
  client: &reqwest::Client,
  cookie_header: &str,
  account_id: &str,
  url: &str,
  dir: &std::path::Path,
) -> Result<(PathBuf, usize, String), (Option<u16>, usize, String)> {
  let resp = client
    .get(url)
    .header(reqwest::header::COOKIE, cookie_header)
    .header(reqwest::header::REFERER, "https://muse.ai/")
    .header(
      reqwest::header::ACCEPT,
      "image/avif,image/webp,image/*,*/*;q=0.8",
    )
    .send()
    .await
    .map_err(|e| (None, 0, format!("请求失败：{e}")))?;
  let status = resp.status().as_u16();
  let mime = resp
    .headers()
    .get(reqwest::header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .unwrap_or("")
    .to_string();
  let bytes = resp
    .bytes()
    .await
    .map_err(|e| (Some(status), 0, format!("读响应失败：{e}")))?;
  if status != 200 {
    return Err((Some(status), bytes.len(), format!("HTTP {status}")));
  }
  let is_image = mime.starts_with("image/")
    || bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47])
    || bytes.starts_with(&[0xff, 0xd8])
    || bytes.starts_with(b"GIF8")
    || (bytes.len() > 12 && &bytes[8..12] == b"WEBP");
  if !is_image {
    return Err((
      Some(status),
      bytes.len(),
      format!(
        "Content-Type 不是图片：{}",
        if mime.is_empty() { "（空）" } else { &mime }
      ),
    ));
  }
  if bytes.len() < 64 {
    return Err((
      Some(status),
      bytes.len(),
      "图片小得不像头像（<64B）".to_string(),
    ));
  }
  let ext = ext_for(&mime, url);
  tokio::fs::create_dir_all(dir)
    .await
    .map_err(|e| (Some(status), bytes.len(), format!("建目录失败：{e}")))?;
  let path = dir.join(format!("{account_id}.{ext}"));
  tokio::fs::write(&path, &bytes)
    .await
    .map_err(|e| (Some(status), bytes.len(), format!("写文件失败：{e}")))?;
  Ok((path, bytes.len(), mime))
}

pub fn avatars_dir(app_data: &std::path::Path) -> PathBuf {
  app_data.join("avatars")
}

pub struct ProbeInput<'a> {
  pub app: &'a tauri::AppHandle,
  pub account_id: &'a str,
  pub cookie_header: &'a str,
  pub proxy_url: Option<&'a url::Url>,
  pub app_data: &'a std::path::Path,
  /// 第三条路要的：这个账号登录时用的 data store uuid（老账号可能是 None）。
  pub store_uuid: Option<&'a str>,
}

/// 三条路依次试；返回报告（含最终路径与每步留痕）。
pub async fn probe(input: ProbeInput<'_>) -> AvatarReport {
  let mut report = AvatarReport {
    account_id: input.account_id.to_string(),
    ..Default::default()
  };
  let Ok(client) = crate::muse::http::build_protocol_http_client(input.proxy_url, 20) else {
    report.push(
      "a0",
      None,
      0,
      "https://muse.ai/",
      Some("初始化 HTTP 客户端失败".into()),
    );
    return report;
  };

  // ── a. 页面 HTML / RSC ─────────────────────────────────────────────
  let mut candidates: Vec<(String, &'static str)> = Vec::new();
  for page in [
    "https://muse.ai/",
    "https://muse.ai/settings",
    "https://muse.ai/account",
  ] {
    let resp = client
      .get(page)
      .header(reqwest::header::COOKIE, input.cookie_header)
      .header(reqwest::header::REFERER, "https://muse.ai/")
      .header(
        reqwest::header::ACCEPT,
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
      )
      .send()
      .await;
    match resp {
      Ok(resp) => {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        let found = urls_in(&body);
        report.push(
          "a:page",
          Some(status),
          body.len(),
          page,
          Some(format!("头像候选 {} 个", found.len())),
        );
        for item in found {
          if !candidates.iter().any(|(u, _)| *u == item.0) {
            candidates.push(item);
          }
        }
      }
      Err(err) => report.push("a:page", None, 0, page, Some(format!("请求失败：{err}"))),
    }
  }

  // ── b. 账号 / 会话接口的 JSON 体 ───────────────────────────────────
  if candidates.is_empty() {
    for (url, body) in [
      ("https://muse.ai/api/auth/check", "{}"),
      ("https://muse.ai/api/session/list", "{}"),
      ("https://muse.ai/api/user/me", ""),
    ] {
      let mut req = if body.is_empty() {
        client.get(url)
      } else {
        client
          .post(url)
          .header(reqwest::header::CONTENT_TYPE, "application/json")
          .body(body.to_string())
      };
      req = req
        .header(reqwest::header::COOKIE, input.cookie_header)
        .header(reqwest::header::REFERER, "https://muse.ai/")
        .header(reqwest::header::ACCEPT, "application/json");
      match req.send().await {
        Ok(resp) => {
          let status = resp.status().as_u16();
          let ctype = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
          let body = resp.text().await.unwrap_or_default();
          if !ctype.contains("json") {
            // 上游对未知接口一律回 SPA HTML：这就是「这里没有头像字段」的证据。
            report.push(
              "b:api",
              Some(status),
              body.len(),
              url,
              Some(format!(
                "返回的不是 JSON（{}），无头像字段",
                if ctype.is_empty() {
                  "无 Content-Type"
                } else {
                  &ctype
                }
              )),
            );
            continue;
          }
          let found = urls_in(&body);
          report.push(
            "b:api",
            Some(status),
            body.len(),
            url,
            Some(format!("JSON · 头像候选 {} 个", found.len())),
          );
          for item in found {
            if !candidates.iter().any(|(u, _)| *u == item.0) {
              candidates.push(item);
            }
          }
        }
        Err(err) => report.push("b:api", None, 0, url, Some(format!("请求失败：{err}"))),
      }
    }
  }

  // ── c. 屏幕外 WebView（复用账号自己的 store） ────────────────────────
  if candidates.is_empty() {
    match crate::muse::avatar_webview::scan(input.app, input.store_uuid).await {
      Ok(hit) => {
        report.push(
          "c:webview",
          Some(200),
          0,
          "https://muse.ai/",
          Some(hit.note.clone()),
        );
        for url in hit.urls {
          if !candidates.iter().any(|(u, _)| *u == url) {
            candidates.push((url, "webview"));
          }
        }
      }
      Err(err) => report.push("c:webview", None, 0, "https://muse.ai/", Some(err)),
    }
  }

  // ── 校验 + 落盘 ───────────────────────────────────────────────────
  let dir = avatars_dir(input.app_data);
  for (url, from) in &candidates {
    match fetch_and_store(&client, input.cookie_header, input.account_id, url, &dir).await {
      Ok((path, bytes, mime)) => {
        report.push(
          format!("verify:{from}"),
          Some(200),
          bytes,
          url.clone(),
          Some(format!("{mime} → {}", path.display())),
        );
        report.url = Some(url.clone());
        report.path = Some(path.to_string_lossy().to_string());
        report.bytes = bytes;
        report.mime = Some(mime);
        report.source = Some(match *from {
          "avatar-field" => "a:page".to_string(),
          "webview" => "c:webview".to_string(),
          other => other.to_string(),
        });
        return report;
      }
      Err((status, bytes, note)) => report.push(
        format!("verify:{from}"),
        status,
        bytes,
        url.clone(),
        Some(note),
      ),
    }
  }
  if candidates.is_empty() {
    report.push(
      "done",
      None,
      0,
      "-",
      Some("三条路都没有头像 URL：UI 不画头像".into()),
    );
  }
  report
}

/// 只带走一个已有的旧头像文件（避免每次启动都重新下载）。
pub fn existing(path: &str) -> Option<(String, usize)> {
  let p = std::path::Path::new(path);
  let meta = std::fs::metadata(p).ok()?;
  if !meta.is_file() || meta.len() == 0 {
    return None;
  }
  Some((path.to_string(), meta.len() as usize))
}
