//! 应用内登录：一个账号 = 一个 WKWebsiteDataStore（按 UUID 隔离），互不覆盖 cookie。
//!
//! 流程：`start` 开一个独立 profile 的登录窗口 → 用户在窗口里登录 muse.ai →
//! `check` 从这个 profile 里把所有 cookie 读出来、筛域、拼成 `k=v; k=v` 头 →
//! 前端拿这个头调 `account_add` 落库（cookie 在库里是密文） → `cancel` 关窗并清掉 profile。
//!
//! 为什么用 data store 而不是 Tauri 的 `data_directory`：
//! macOS 上 WKWebView 没有 per-window 的 data directory，替代物就是
//! `WKWebsiteDataStore.dataStoreForIdentifier(_:)`（macOS 14+，本项目最低 13 但
//! 14+ 才有隔离；13 上 wry 会回退到默认 store 并共用 cookie —— 见 README 已知限制）。
//!
//! cookie 的读取逻辑移植自上游 `Agents/src-tauri/src/platform.rs`
//! （`read_macos_cookies_for_url`），**只保留「读」**：写 cookie 走 `account_update`
//! 的明文导入路径，不需要 objc 那套。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use uuid::Uuid;

use super::endpoints::MUSE_ORIGIN;
use super::types::ProtocolOutcome;

/// 登录窗口加载的页面。登录后会跳回站内，cookie 落在同一个 store 里。
const LOGIN_URL: &str = MUSE_ORIGIN;

/// 只收这些域（含子域）的 cookie。多收几个域是刻意的：Noise 网关在 metaaivm.com 上。
const COOKIE_DOMAINS: &[&str] = &["muse.ai", "meta.ai", "hatch.ai", "metaaivm.com"];

const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// 从某个 profile 里读出来的一条 cookie（原始形态，未过滤）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawCookie {
  pub name: String,
  pub value: String,
  pub domain: String,
  pub path: String,
  pub expired: bool,
}

/// 每 4 秒最多探测一次登录态（登录靠 `/api/auth/check` 判定，避免把「页面下发的
/// 非登录 cookie」当成登录成功）。
const PROBE_INTERVAL: Duration = Duration::from_secs(4);

/// 登录窗口登记表：uuid → window label / 上次探测时间。
#[derive(Default)]
pub struct LoginManager {
  open: Mutex<HashMap<String, String>>,
  probed: Mutex<HashMap<String, Instant>>,
}

impl LoginManager {
  pub fn new() -> Self {
    Self::default()
  }

  /// 开一个独立 profile 的登录窗口，返回这个账号的 uuid（16 字节 = data store 标识）。
  pub fn start(&self, app: &AppHandle, alias: &str) -> Result<String, String> {
    let uuid = Uuid::new_v4();
    let label = format!("login-{}", &uuid.simple().to_string()[..8]);
    let url = url::Url::parse(LOGIN_URL).map_err(|e| format!("登录地址无效: {e}"))?;

    let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
      .title(format!("登录 Muse · {alias}"))
      .inner_size(520.0, 800.0)
      .min_inner_size(420.0, 560.0)
      .resizable(true)
      .center()
      .data_store_identifier(*uuid.as_bytes());

    // macOS 上 data_directory 不生效（wry 只在 Windows/Linux 用），这里显式写出来,
    // 是为了让别的平台编译时行为也一致：一台机器一个 profile。
    #[cfg(not(target_os = "macos"))]
    let builder = builder.data_directory(
      app
        .path()
        .app_data_dir()
        .map_err(|e| format!("取应用数据目录失败: {e}"))?
        .join("login-profiles")
        .join(uuid.to_string()),
    );

    builder
      .build()
      .map_err(|e| format!("打开登录窗口失败: {e}"))?;

    if let Ok(mut map) = self.open.lock() {
      map.insert(uuid.to_string(), label);
    }
    eprintln!("[login] start uuid={uuid}（独立 data store）");
    Ok(uuid.to_string())
  }

  /// 读该 profile 的 cookie，能拼出 Cookie 头就返回它；没登录返回 `None`。
  pub async fn check(&self, app: &AppHandle, uuid: &str) -> Result<Option<String>, String> {
    // 用户把登录窗口关了就别再空转轮询了：让前端把「开始登录」重新点亮。
    if !self.is_open(app, uuid) {
      return Err("登录窗口已关闭，请重新点「开始登录」".to_string());
    }
    // 登录阶段还没有账号级代理，fail-closed 下唯一的联网路径是全局直连放行。
    // 不能像以前那样静默返回 None：否则用户在弹窗里登录成功，前端仍永远停在
    // 「等待你在登录窗口里完成登录」。返回带标记的错误，让前端给出一键放行。
    if !crate::net::egress::direct_allowed() {
      eprintln!("[login] 出口被拦截：allow_direct=false，登录态校验无法发出");
      return Err(
        "EGRESS_BLOCKED:严格出口模式下无法校验登录态。点「允许直连并继续」后重试，或改用「粘贴 Cookie 手动添加」。"
          .to_string(),
      );
    }
    let cookies = read_raw(app, uuid).await?;
    let Some(header) = cookie_header_from(&cookies) else {
      return Ok(None);
    };
    // 关键：muse.ai 在「未登录」时也会下发一批 hatch_native_auth_* cookie，
    // 所以「有 cookie」≠「登录了」。唯一可靠的判据是 /api/auth/check 返回 200。
    if !self.should_probe(uuid) {
      return Ok(None);
    }
    match super::legacy::auth_check(None, &header).await {
      ProtocolOutcome::Ok(true) => {
        eprintln!(
          "[login] check uuid={uuid} → 已登录（{} 个 cookie）",
          cookies.len()
        );
        Ok(Some(header))
      }
      other => {
        eprintln!("[login] check uuid={uuid} → 未登录（auth_check={other:?}）");
        Ok(None)
      }
    }
  }

  fn should_probe(&self, uuid: &str) -> bool {
    let now = Instant::now();
    let Ok(mut map) = self.probed.lock() else {
      return true;
    };
    match map.get(uuid) {
      Some(last) if now.duration_since(*last) < PROBE_INTERVAL => false,
      _ => {
        map.insert(uuid.to_string(), now);
        true
      }
    }
  }

  /// 关窗口 + 清掉这个 profile 的所有站点数据。
  pub async fn cancel(&self, app: &AppHandle, uuid: &str) -> Result<(), String> {
    let id = Uuid::parse_str(uuid.trim()).map_err(|e| format!("uuid 无效: {e}"))?;
    let label = self
      .open
      .lock()
      .ok()
      .and_then(|mut map| map.remove(uuid.trim()));
    if let Ok(mut map) = self.probed.lock() {
      map.remove(uuid.trim());
    }
    if let Some(label) = label {
      if let Some(window) = app.get_webview_window(&label) {
        let _ = window.close();
      }
    }
    // 窗口关掉之后再清 store：反过来的话 WebKit 会把正在用的库重建出来。
    let purged = purge_store(app, id).await;
    eprintln!("[login] cancel uuid={uuid} purge={purged:?}");
    Ok(())
  }

  /// 只关窗口、**不清** data store：头像第三条路之后还要用这份登录态。
  pub async fn close(&self, app: &AppHandle, uuid: &str) -> Result<(), String> {
    let label = self
      .open
      .lock()
      .ok()
      .and_then(|mut map| map.remove(uuid.trim()));
    if let Ok(mut map) = self.probed.lock() {
      map.remove(uuid.trim());
    }
    if let Some(label) = label {
      if let Some(window) = app.get_webview_window(&label) {
        let _ = window.close();
      }
    }
    eprintln!("[login] close uuid={uuid}（保留 data store 给头像复用）");
    Ok(())
  }

  /// 这个 uuid 是否还有打开的登录窗口（用户手动关窗后不要再轮询）。
  pub fn is_open(&self, app: &AppHandle, uuid: &str) -> bool {
    let label = self
      .open
      .lock()
      .ok()
      .and_then(|map| map.get(uuid.trim()).cloned());
    match label {
      Some(label) => app.get_webview_window(label.as_str()).is_some(),
      None => false,
    }
  }
}

/// 读某个 uuid 的原始 cookie（不过滤）。`check` 与 dev 自检共用。
pub(crate) async fn read_raw(app: &AppHandle, uuid: &str) -> Result<Vec<RawCookie>, String> {
  let id = Uuid::parse_str(uuid.trim()).map_err(|e| format!("uuid 无效: {e}"))?;
  read_store_cookies(app, id).await
}

/// 域是否在允许清单里（`muse.ai`、`.muse.ai`、`www.muse.ai` 都算）。
pub fn domain_allowed(domain: &str) -> bool {
  let bare = domain.trim().trim_start_matches('.').to_ascii_lowercase();
  if bare.is_empty() {
    return false;
  }
  COOKIE_DOMAINS
    .iter()
    .any(|allowed| bare == *allowed || bare.ends_with(&format!(".{allowed}")))
}

/// 纯逻辑：把读到的 cookie 过滤 + 排序 + 拼成 Cookie 头。
///
/// 排序按 path 长度倒序（RFC 6265 §5.4 的发送顺序），同长度按名字稳定排序，
/// 这样同一个账号每次拼出来的头是**同一个字符串**，方便「cookie 指纹」比对。
pub fn cookie_header_from(cookies: &[RawCookie]) -> Option<String> {
  let mut picked: Vec<&RawCookie> = cookies
    .iter()
    .filter(|c| !c.expired && domain_allowed(&c.domain) && !is_noise_cookie_name(&c.name))
    .collect();
  if picked.is_empty() {
    return None;
  }
  picked.sort_by(|a, b| {
    b.path
      .len()
      .cmp(&a.path.len())
      .then_with(|| a.name.cmp(&b.name))
  });
  let pairs: Vec<String> = picked
    .iter()
    .map(|c| format!("{}={}", c.name, c.value))
    .collect();
  Some(pairs.join("; "))
}

/// 埋点 / 统计类 cookie 不进协议请求头。移植自上游 `is_noise_cookie_name`。
///
/// 与上游的唯一差别：`hatch_` / `muse_` 开头的一律不当噪声。Muse 自己的登录态就是
/// `hatch_native_auth_*`，其中 `hatch_native_auth_csrf` 会被下面的 "csrf" 子串规则误杀，
/// 而 CSRF cookie 是 POST 时必须回传的。
fn is_noise_cookie_name(name: &str) -> bool {
  let lower = name.trim().to_ascii_lowercase();
  if lower.is_empty() {
    return true;
  }
  if lower.starts_with("hatch_") || lower.starts_with("muse_") {
    return false;
  }
  const EXACT: &[&str] = &[
    "_ga",
    "_gid",
    "_gat",
    "_fbp",
    "_fbc",
    "_ttclid",
    "_uetsid",
    "_uetvid",
    "_clck",
    "_clsk",
    "__cf_bm",
    "cf_clearance",
    "__cfduid",
    "_cfuvid",
    "__cflb",
    "ak_bmsc",
    "bm_sz",
    "bm_sv",
    "_abck",
    "aws-waf-token",
    "hubspotutk",
    "_rdt_uuid",
    "_pin_unauth",
    "muc_ads",
    "locale",
    "lang",
    "theme",
    "color_scheme",
    "tz",
    "timezone",
    "dpr",
    "wd",
    "viewport",
    "datr",
    "sb",
    "fr",
    "oai-did",
    "device_id",
    "did",
    "client_id",
    "guest_id",
    "anon_id",
  ];
  if EXACT.contains(&lower.as_str()) {
    return true;
  }
  const PREFIXES: &[&str] = &[
    "_ga_",
    "_gid_",
    "_gat_",
    "_gcl_",
    "_hj",
    "_pk_",
    "_ym_",
    "_dd_s",
    "ajs_",
    "amplitude_",
    "mp_",
    "ph_",
    "intercom-",
    "__hs",
    "__cf",
    "cf_",
    "incap_ses_",
    "visid_incap_",
  ];
  if PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) {
    return true;
  }
  const SUBSTRINGS: &[&str] = &[
    "csrf",
    "xsrf",
    "analytics",
    "telemetry",
    "sentry",
    "datadog",
    "intercom",
  ];
  SUBSTRINGS.iter().any(|part| lower.contains(part))
}

/// 读一个 profile 里的全部 cookie。
#[cfg(target_os = "macos")]
async fn read_store_cookies(app: &AppHandle, uuid: Uuid) -> Result<Vec<RawCookie>, String> {
  use objc2::{AnyThread, MainThreadMarker};
  use objc2_foundation::{NSArray, NSHTTPCookie, NSString, NSUUID};
  use objc2_web_kit::WKWebsiteDataStore;
  use std::cell::RefCell;
  use std::ptr::NonNull;

  let (sender, receiver) = tokio::sync::oneshot::channel();
  app
    .run_on_main_thread(move || {
      let identifier = NSString::from_str(&uuid.to_string());
      let Some(identifier) = NSUUID::initWithUUIDString(NSUUID::alloc(), &identifier) else {
        let _ = sender.send(Err(format!("账号资料标识无效: {uuid}")));
        return;
      };
      let Some(main_thread) = MainThreadMarker::new() else {
        let _ = sender.send(Err("读取账号 Cookie 失败（不在主线程）".to_string()));
        return;
      };
      // dataStoreForIdentifier 在 macOS 14+ 才真正隔离；13 上会退化成默认 store。
      let store = unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&identifier, main_thread) };
      let cookie_store = unsafe { store.httpCookieStore() };
      let store_holder = RefCell::new(Some(store));
      let sender = RefCell::new(Some(sender));
      let callback = block2::RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
        // store 必须在回调期间活着，否则 WebKit 可能提前释放它。
        let _keep_store = store_holder.borrow_mut().take();
        let now_ms = crate::store::db::now_ms().max(0) as u64;
        let mut out = Vec::new();
        for cookie in unsafe { cookies.as_ref() }.to_vec() {
          let expires_at_ms = cookie
            .expiresDate()
            .and_then(|date| unix_secs_f64_to_ms(date.timeIntervalSince1970()));
          let expired = expires_at_ms.is_some_and(|exp| exp <= now_ms)
            || cookie
              .expiresDate()
              .is_some_and(|date| date.timeIntervalSinceNow() <= 0.0);
          out.push(RawCookie {
            name: cookie.name().to_string(),
            value: cookie.value().to_string(),
            domain: cookie.domain().to_string(),
            path: cookie.path().to_string(),
            expired,
          });
        }
        if let Some(sender) = sender.borrow_mut().take() {
          let _ = sender.send(Ok(out));
        }
      });
      unsafe { cookie_store.getAllCookies(&callback) };
    })
    .map_err(|_| "读取账号 Cookie 失败（无法回到主线程）".to_string())?;

  tokio::time::timeout(READ_TIMEOUT, receiver)
    .await
    .map_err(|_| "读取账号 Cookie 超时".to_string())?
    .map_err(|_| "读取账号 Cookie 中断".to_string())?
}

#[cfg(not(target_os = "macos"))]
async fn read_store_cookies(_app: &AppHandle, _uuid: Uuid) -> Result<Vec<RawCookie>, String> {
  Err("应用内登录目前只支持 macOS（Windows/Linux 走 CSV 导入 cookie）".to_string())
}

/// 清掉一个 profile 的全部站点数据（cookie + localStorage + 缓存）。
#[cfg(target_os = "macos")]
async fn purge_store(app: &AppHandle, uuid: Uuid) -> Result<(), String> {
  use objc2::{AnyThread, MainThreadMarker};
  use objc2_foundation::{NSDate, NSString, NSUUID};
  use objc2_web_kit::WKWebsiteDataStore;

  let (sender, receiver) = tokio::sync::oneshot::channel();
  app
    .run_on_main_thread(move || {
      let identifier = NSString::from_str(&uuid.to_string());
      let Some(identifier) = NSUUID::initWithUUIDString(NSUUID::alloc(), &identifier) else {
        let _ = sender.send(Err(format!("账号资料标识无效: {uuid}")));
        return;
      };
      let Some(main_thread) = MainThreadMarker::new() else {
        let _ = sender.send(Err("清理账号资料失败（不在主线程）".to_string()));
        return;
      };
      let store = unsafe { WKWebsiteDataStore::dataStoreForIdentifier(&identifier, main_thread) };
      let types = unsafe { WKWebsiteDataStore::allWebsiteDataTypes(main_thread) };
      let since = NSDate::distantPast();
      let sender = std::cell::RefCell::new(Some(sender));
      let done = block2::RcBlock::new(move || {
        if let Some(sender) = sender.borrow_mut().take() {
          let _ = sender.send(Ok(()));
        }
      });
      unsafe {
        store.removeDataOfTypes_modifiedSince_completionHandler(&types, &since, &done);
      }
    })
    .map_err(|_| "清理账号资料失败（无法回到主线程）".to_string())?;

  tokio::time::timeout(READ_TIMEOUT, receiver)
    .await
    .map_err(|_| "清理账号资料超时".to_string())?
    .map_err(|_| "清理账号资料中断".to_string())??;
  Ok(())
}

#[cfg(not(target_os = "macos"))]
async fn purge_store(_app: &AppHandle, _uuid: Uuid) -> Result<(), String> {
  Ok(())
}

#[cfg(target_os = "macos")]
fn unix_secs_f64_to_ms(secs: f64) -> Option<u64> {
  if !secs.is_finite() || secs < 0.0 {
    return None;
  }
  Some((secs * 1000.0) as u64)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn cookie(name: &str, value: &str, domain: &str, path: &str) -> RawCookie {
    RawCookie {
      name: name.to_string(),
      value: value.to_string(),
      domain: domain.to_string(),
      path: path.to_string(),
      expired: false,
    }
  }

  #[test]
  fn no_cookies_means_not_logged_in() {
    assert_eq!(cookie_header_from(&[]), None);
  }

  #[test]
  fn only_allowed_domains_are_kept() {
    assert!(domain_allowed("muse.ai"));
    assert!(domain_allowed(".muse.ai"));
    assert!(domain_allowed("www.muse.ai"));
    assert!(domain_allowed("hatch.metaaivm.com"));
    assert!(!domain_allowed("muse.ai.evil.com"));
    assert!(!domain_allowed("notmuse.ai"));
    assert!(!domain_allowed(""));

    let header = cookie_header_from(&[
      cookie("__session", "good", ".muse.ai", "/"),
      cookie("__session", "evil", ".muse.ai.evil.com", "/"),
    ])
    .unwrap();
    assert_eq!(header, "__session=good");
  }

  #[test]
  fn first_party_auth_cookies_survive_the_noise_filter() {
    // Muse 自己的 csrf cookie名字里含 "csrf"，但它必须回传，不能被当噪声丢掉。
    let header = cookie_header_from(&[
      cookie("hatch_native_auth_csrf", "c1", "muse.ai", "/"),
      cookie("hatch_native_auth_state", "s1", "muse.ai", "/"),
      cookie("_ga", "GA1.2", ".muse.ai", "/"),
    ])
    .unwrap();
    assert!(header.contains("hatch_native_auth_csrf=c1"), "{header}");
    assert!(header.contains("hatch_native_auth_state=s1"), "{header}");
    assert!(!header.contains("_ga="), "{header}");
  }

  #[test]
  fn noise_cookies_are_dropped() {
    assert_eq!(
      cookie_header_from(&[cookie("_ga", "GA1.2", ".muse.ai", "/")]),
      None
    );
    let header = cookie_header_from(&[
      cookie("_ga", "GA1.2", ".muse.ai", "/"),
      cookie("__secure-auth", "tok", ".muse.ai", "/"),
    ])
    .unwrap();
    assert_eq!(header, "__secure-auth=tok");
  }

  #[test]
  fn expired_cookies_are_dropped() {
    let mut expired = cookie("__session", "old", ".muse.ai", "/");
    expired.expired = true;
    assert_eq!(cookie_header_from(&[expired]), None);
  }

  #[test]
  fn header_is_stable_and_longest_path_first() {
    let cookies = vec![
      cookie("b", "2", ".muse.ai", "/"),
      cookie("a", "1", ".muse.ai", "/"),
      cookie("c", "3", ".muse.ai", "/app"),
    ];
    let header = cookie_header_from(&cookies).unwrap();
    assert_eq!(header, "c=3; a=1; b=2");
    // 同一个集合多次拼装结果必须一致（cookie 指纹比对依赖这个性质）。
    assert_eq!(cookie_header_from(&cookies).unwrap(), header);
  }
}
