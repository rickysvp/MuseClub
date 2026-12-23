//! 上游会话（Muse 里叫 session，UI 上叫「会话 / 分支」）。
//!
//! 端点是**上游代码里真的在用**的那个，不是我猜的：
//! `GET /api/session/list` 走 Noise 一元通道，返回 `{sessions:[…]}`（见 legacy.rs 里
//! `ensure_side_chat_session` 的同一处调用）。历史用 `/chat/history?session_id=…`。
//!
//! 上游的「分支」语义：一次对话 = 一个 session；一个 session 里可以有多条消息。
//! 如果 session 行里带 `parent_session_id` / `forked_from` 之类的字段，就当作分支父子
//! 关系展示；拿不到就只展示平铺的会话列表 —— **不做任何字段猜测性填充**。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use url::Url;

use super::http::build_protocol_http_client;
use super::legacy::{self, MuseNoiseConn};
use super::types::ProtocolOutcome;

/// 一个上游会话。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
  pub id: String,
  #[serde(default)]
  pub title: String,
  #[serde(default)]
  pub snippet: String,
  #[serde(default)]
  pub archived: bool,
  #[serde(default)]
  pub pinned: bool,
  #[serde(default)]
  pub unread: i64,
  /// 上游的 `is_primary`：主会话。
  #[serde(default)]
  pub is_primary: bool,
  /// 上游的 `is_thread`：这个会话在 Muse 里是「线程/分支」形态。
  #[serde(default)]
  pub is_thread: bool,
  #[serde(default)]
  pub updated_at: Option<i64>,
  /// 上游若给出父会话（分支来源）就填，否则 None。
  ///
  /// 实测 `/api/session/list` 的返回里**没有**任何 parent/fork 字段
  /// （字段全集：archived, can_send_actions, can_send_messages, created_at_ms,
  /// is_primary, is_thread, pinned, session_id, snippet, status, title,
  /// unread_count, updated_at_ms），所以这里真实为 None —— 不猜、不编。
  #[serde(default)]
  pub parent_id: Option<String>,
}

const SESSION_LIST_PATH: &str = "/api/session/list";

fn first_str<'a>(row: &'a serde_json::Value, keys: &[&str]) -> Option<&'a str> {
  keys.iter().find_map(|key| {
    row
      .get(*key)
      .and_then(serde_json::Value::as_str)
      .map(str::trim)
      .filter(|s| !s.is_empty())
  })
}

fn first_i64(row: &serde_json::Value, keys: &[&str]) -> Option<i64> {
  keys.iter().find_map(|key| {
    row.get(*key).and_then(|v| {
      v.as_i64().or_else(|| {
        v.as_str()
          .and_then(|s| s.trim().parse::<i64>().ok())
          .or_else(|| v.as_str().and_then(chrono_like_millis))
      })
    })
  })
}

fn chrono_like_millis(raw: &str) -> Option<i64> {
  let s = raw.trim();
  if s.len() < 19 {
    return None;
  }
  let date = &s[..10];
  let time = &s[11..19];
  let mut parts = date.split('-');
  let y: i64 = parts.next()?.parse().ok()?;
  let mo: i64 = parts.next()?.parse().ok()?;
  let d: i64 = parts.next()?.parse().ok()?;
  let mut t = time.split(':');
  let h: i64 = t.next()?.parse().ok()?;
  let mi: i64 = t.next()?.parse().ok()?;
  let se: i64 = t.next()?.parse().ok()?;
  Some(days_from_civil(y, mo, d) * 86_400_000 + (h * 3600 + mi * 60 + se) * 1000)
}

/// Howard Hinnant 的 days_from_civil（不引 chrono，就为算个排序用）。
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
  let y = if m <= 2 { y - 1 } else { y };
  let era = if y >= 0 { y } else { y - 399 } / 400;
  let yoe = y - era * 400;
  let mp = (m + 9) % 12;
  let doy = (153 * mp + 2) / 5 + d - 1;
  let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
  era * 146_097 + doe - 719_468
}

/// 从 `/api/session/list` 的响应里挑出会话数组（上游把结果包在 result/data 里）。
pub fn sessions_from_value(root: &serde_json::Value) -> Vec<SessionInfo> {
  let candidates = [
    Some(root),
    root.get("result"),
    root.get("data"),
    root.get("result").and_then(|r| r.get("data")),
  ];
  let mut rows: Option<&Vec<serde_json::Value>> = None;
  for obj in candidates.into_iter().flatten() {
    if let Some(arr) = obj.get("sessions").and_then(|v| v.as_array()) {
      rows = Some(arr);
      break;
    }
    if let Some(arr) = obj.as_array() {
      rows = Some(arr);
      break;
    }
  }
  let Some(rows) = rows else {
    return Vec::new();
  };
  rows
    .iter()
    .filter_map(|row| {
      let id = first_str(row, &["session_id", "id", "sid"])?.to_string();
      let archived = row
        .get("archived")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
      let deleted = row
        .get("deleted")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
      if deleted {
        return None;
      }
      Some(SessionInfo {
        id,
        title: first_str(row, &["title", "name", "summary"])
          .unwrap_or("")
          .to_string(),
        snippet: first_str(row, &["snippet", "preview"])
          .unwrap_or("")
          .chars()
          .take(160)
          .collect(),
        archived,
        pinned: row
          .get("pinned")
          .and_then(serde_json::Value::as_bool)
          .unwrap_or(false),
        unread: row
          .get("unread_count")
          .and_then(serde_json::Value::as_i64)
          .unwrap_or(0),
        is_primary: row
          .get("is_primary")
          .and_then(serde_json::Value::as_bool)
          .unwrap_or(false),
        is_thread: row
          .get("is_thread")
          .and_then(serde_json::Value::as_bool)
          .unwrap_or(false),
        updated_at: first_i64(
          row,
          &[
            "updated_at_ms",
            "updated_at",
            "created_at_ms",
            "last_message_at",
            "created_at",
          ],
        ),
        parent_id: first_str(
          row,
          &[
            "parent_session_id",
            "parent_id",
            "forked_from_session_id",
            "forked_from",
            "branch_of",
            "source_session_id",
          ],
        )
        .map(ToString::to_string),
      })
    })
    .collect()
}

/// 拉一次上游会话列表。失败返回人话错误（前端直接把这句话显示出来）。
/// 会话列表缓存：一次 Noise 往返要十几秒，切账号时不该重来一遍。
/// TTL 短（2 分钟）够了 —— 新建会话那条会同时写本地，本地列表照旧。
const SESSIONS_TTL: Duration = Duration::from_secs(120);
type SessionsCache = Mutex<HashMap<String, (Instant, Vec<SessionInfo>)>>;
static SESSIONS_CACHE: OnceLock<SessionsCache> = OnceLock::new();

/// cookie / 出口变了，这个账号的会话列表缓存就作废。
pub fn invalidate_sessions_cache(account_uuid: &str) {
  if let Some(cache) = SESSIONS_CACHE.get() {
    if let Ok(mut guard) = cache.lock() {
      guard.remove(account_uuid);
    }
  }
}

pub async fn fetch_sessions(
  account_uuid: &str,
  proxy_url: Option<&Url>,
  cookie_header: &str,
) -> Result<Vec<SessionInfo>, String> {
  if cookie_header.trim().is_empty() {
    return Err("账号没有 cookie".to_string());
  }
  if let Some(cache) = SESSIONS_CACHE.get() {
    if let Ok(guard) = cache.lock() {
      if let Some((at, rows)) = guard.get(account_uuid) {
        if at.elapsed() < SESSIONS_TTL {
          eprintln!("[muse-threads] 命中缓存（{} 条）", rows.len());
          return Ok(rows.clone());
        }
      }
    }
  }
  let started = Instant::now();
  let client = build_protocol_http_client(proxy_url, 20)?;
  let mut conn: MuseNoiseConn =
    match legacy::connect_muse_noise(&client, account_uuid, proxy_url, cookie_header).await {
      ProtocolOutcome::Ok(conn) => conn,
      ProtocolOutcome::NeedsAuth(msg) => return Err(msg),
      ProtocolOutcome::FallbackWebView(msg) => return Err(msg),
      ProtocolOutcome::NeedsApproval { .. } => return Err("会话列表返回了审批态".to_string()),
    };
  eprintln!(
    "[muse-threads] Noise 通道就绪 {}ms",
    started.elapsed().as_millis()
  );
  let (status, value) = conn
    .unary_json(0, "GET", SESSION_LIST_PATH, &[], Duration::from_secs(12))
    .await?;
  eprintln!(
    "[muse-threads] {SESSION_LIST_PATH} HTTP {status} {}ms",
    started.elapsed().as_millis()
  );
  if !(200..300).contains(&status) {
    return Err(format!(
      "上游 {SESSION_LIST_PATH} HTTP {status}：{}",
      snippet(&value)
    ));
  }
  // 把真实字段名打出来（只打 key，不打值），这样「有没有分支字段」是有据可查而不是猜的。
  if let Some(first) = value
    .get("sessions")
    .and_then(|v| v.as_array())
    .and_then(|a| a.first())
  {
    if let Some(map) = first.as_object() {
      let keys: Vec<&str> = map.keys().map(String::as_str).collect();
      eprintln!("[muse-threads] session 字段: {}", keys.join(", "));
    }
  }
  let rows = sessions_from_value(&value);
  let cache = SESSIONS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
  if let Ok(mut guard) = cache.lock() {
    guard.insert(account_uuid.to_string(), (Instant::now(), rows.clone()));
  }
  Ok(rows)
}

fn snippet(value: &serde_json::Value) -> String {
  value.to_string().chars().take(180).collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_wrapped_session_list_and_drops_deleted() {
    let value = serde_json::json!({
      "ok": true,
      "result": { "sessions": [
        { "session_id": "s1", "title": "第一个", "updated_at_ms": 100, "is_primary": true },
        { "id": "s2", "title": "分支", "parent_session_id": "s1", "archived": true, "is_thread": true },
        { "session_id": "s3", "deleted": true }
      ]}
    });
    let rows = sessions_from_value(&value);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, "s1");
    assert_eq!(rows[0].title, "第一个");
    assert!(rows[0].parent_id.is_none());
    assert_eq!(rows[1].parent_id.as_deref(), Some("s1"));
    assert!(rows[1].archived);
    assert!(rows[0].is_primary);
    assert!(rows[1].is_thread);
    assert_eq!(rows[0].updated_at, Some(100));
  }

  #[test]
  fn tolerates_missing_or_odd_payloads() {
    assert!(sessions_from_value(&serde_json::json!({"ok": false})).is_empty());
    assert!(sessions_from_value(&serde_json::json!({"result": {"sessions": []}})).is_empty());
    let bare = serde_json::json!([{ "session_id": "x" }]);
    assert_eq!(sessions_from_value(&bare).len(), 1);
  }

  #[test]
  fn sorts_iso_timestamps_without_chrono() {
    assert_eq!(
      chrono_like_millis("1970-01-02T00:00:00Z"),
      Some(86_400_000_i64)
    );
    assert_eq!(chrono_like_millis("nope"), None);
  }
}

/// 真机探针：用本机已登录账号把 `/api/session/list` 的真实返回打出来。
/// 只在手动跑时执行：
///   cargo test --lib threads::probe_real_sessions -- --ignored --nocapture
#[cfg(test)]
mod probe {
  use super::*;
  use crate::store::Store;
  use std::path::PathBuf;

  fn outcome_label(conn: &ProtocolOutcome<MuseNoiseConn>) -> String {
    match conn {
      ProtocolOutcome::Ok(_) => "ok".to_string(),
      ProtocolOutcome::NeedsAuth(m) => format!("NeedsAuth({m})"),
      ProtocolOutcome::FallbackWebView(m) => format!("Fallback({m})"),
      ProtocolOutcome::NeedsApproval { .. } => "NeedsApproval".to_string(),
    }
  }

  fn app_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
      .join("Library/Application Support/com.rickylau.musemanager")
  }

  #[test]
  #[ignore]
  fn probe_real_sessions() {
    let dir = app_dir();
    let store =
      Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
    crate::net::egress::set_allow_direct(store.settings().allow_direct);
    let account = store
      .list_accounts()
      .expect("list")
      .into_iter()
      .find(|a| a.cookie_fingerprint.is_some())
      .expect("没有已登录账号");
    let cookie = store.cookie(&account.id).expect("cookie").expect("empty");
    let proxy = account
      .proxy_url
      .as_deref()
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .map(|s| Url::parse(s).expect("proxy"));

    let rt = tokio::runtime::Runtime::new().expect("rt");
    rt.block_on(async move {
      let client = build_protocol_http_client(proxy.as_ref(), 20).expect("client");
      let mut conn =
        match legacy::connect_muse_noise(&client, &account.id, proxy.as_ref(), &cookie).await {
          ProtocolOutcome::Ok(conn) => conn,
          other => {
            println!("[probe] connect 失败: {}", outcome_label(&other));
            return;
          }
        };
      println!("[probe] connected");
      for path in ["/api/session/list", "/session/list"] {
        match conn
          .unary_json(0, "GET", path, &[], Duration::from_secs(12))
          .await
        {
          Ok((status, value)) => {
            let text = value.to_string();
            println!(
              "[probe] GET {path} -> {status} len={} body={}",
              text.len(),
              text.chars().take(2500).collect::<String>()
            );
          }
          Err(err) => println!("[probe] GET {path} err: {err}"),
        }
      }
    });
  }
}
