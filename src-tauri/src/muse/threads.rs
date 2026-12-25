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
  /// 上游的 `can_send_messages`：**false 就是只读会话**（网页端也发不进去，409
  /// read_only_session）。缺字段按可发处理，但只读行一定带这个 false。
  pub can_send_messages: bool,
  /// 上游给只读原因的原始码（实测 `peer`），不做翻译、原样给前端。
  #[serde(default)]
  pub read_only_reason: Option<String>,
  /// 上游 `channel`（实测 `peer`）。
  #[serde(default)]
  pub channel: Option<String>,
  /// 对方 Muse 的 id（`muse1…`）。只读 peer 会话才有，用来指路。
  #[serde(default)]
  pub peer_muse: Option<String>,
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
        can_send_messages: row
          .get("can_send_messages")
          .and_then(serde_json::Value::as_bool)
          .unwrap_or(true),
        read_only_reason: first_str(row, &["read_only_reason"]).map(ToString::to_string),
        channel: first_str(row, &["channel"]).map(ToString::to_string),
        peer_muse: first_str(row, &["peer_muse", "peer_session_id"]).map(ToString::to_string),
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

/// 上游 `/api/session/list` 的**全部**形态（证据见下）：
///
/// - 端点本身没有任何分页参数：`?limit/offset/cursor/page/before/include_archived`
///   一律返回与无参**字节完全相同**的响应，顶层只有 `{ok, result:{sessions}}`，
///   没有任何 `total / has_more / next_cursor` 字段（真机探针 `probe_real_sessions` 实测）。
/// - 网页端（`/_next/static/immutable/chunks/0_49wqtium4po.js`）自己也不翻页，它发两次：
///   `sessions.list` body `{include_peer_sidechats:true}`，
///   以及 `{include_peer_sidechats:true, view:"archived"}`（`archived-sessions.list`）。
///   GET 的 body 由网关序列化成 query（`/api/session/list?include_peer_sidechats=true`）。
/// - `view` 只有 `active` / `archived` 两个合法值（`?view=default` 会被上游 400：
///   "`view` must be `active` or `archived`, got `default`"）。
///
/// 所以「全量」= active 页 ∪ archived 页；两页各拉一次，合并去重。这里仍写成循环 +
/// 上限 + 间隔，是为了将来上游真加了分页时不用改调用方。
const SESSION_PAGE_LIMIT: usize = 100;
const SESSION_TOTAL_CAP: usize = 500;
const SESSION_PAGE_GAP: Duration = Duration::from_millis(150);

/// 一次「全量会话」的结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPage {
  pub sessions: Vec<SessionInfo>,
  /// 某一页失败或撞到 `SESSION_TOTAL_CAP`：列表是全量的真子集，UI 要显示成 `N+`。
  pub truncated: bool,
  pub note: Option<String>,
}

/// 合并两页：按 session_id 去重（先到的赢，active 页在前），并按上限截断。
fn merge_pages(pages: Vec<(String, Vec<SessionInfo>)>) -> (Vec<SessionInfo>, bool) {
  let mut out: Vec<SessionInfo> = Vec::new();
  let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
  let mut hit_cap = false;
  for (_view, rows) in pages {
    if rows.len() > SESSION_PAGE_LIMIT {
      // 单页超限：上游没分页，这已经是我们能拿到的全部，但只截到上限。
      hit_cap = true;
    }
    for row in rows {
      if out.len() >= SESSION_TOTAL_CAP {
        hit_cap = true;
        break;
      }
      if seen.insert(row.id.clone()) {
        out.push(row);
      }
    }
  }
  (out, hit_cap)
}

/// 拉一次上游会话列表（全量：active + archived）。失败返回人话错误。
/// 会话列表缓存：一次 Noise 往返要十几秒，切账号时不该重来一遍。
/// TTL 短（2 分钟）够了 —— 新建会话那条会同时写本地，本地列表照旧。
const SESSIONS_TTL: Duration = Duration::from_secs(120);
type SessionsCache = Mutex<HashMap<String, (Instant, SessionPage)>>;
static SESSIONS_CACHE: OnceLock<SessionsCache> = OnceLock::new();

/// cookie / 出口变了，这个账号的会话列表缓存就作废。
pub fn invalidate_sessions_cache(account_uuid: &str) {
  if let Some(cache) = SESSIONS_CACHE.get() {
    if let Ok(mut guard) = cache.lock() {
      guard.remove(account_uuid);
    }
  }
}

/// 只读缓存（绝不联网）：发送前判可发性用，缓存没命中就当「不知道」，交给上游裁决。
pub fn cached_sessions(account_uuid: &str) -> Option<SessionPage> {
  let cache = SESSIONS_CACHE.get()?;
  let guard = cache.lock().ok()?;
  let (at, page) = guard.get(account_uuid)?;
  if at.elapsed() < SESSIONS_TTL {
    Some(page.clone())
  } else {
    None
  }
}

/// 两页的请求路径（网页端真调用点同款参数；GET 一律走 query）。
fn session_paths() -> [(&'static str, String); 2] {
  [
    (
      "active",
      format!("{SESSION_LIST_PATH}?include_peer_sidechats=true"),
    ),
    (
      "archived",
      format!("{SESSION_LIST_PATH}?include_peer_sidechats=true&view=archived"),
    ),
  ]
}

pub async fn fetch_sessions(
  account_uuid: &str,
  proxy_url: Option<&Url>,
  cookie_header: &str,
) -> Result<SessionPage, String> {
  if cookie_header.trim().is_empty() {
    return Err("账号没有 cookie".to_string());
  }
  if let Some(cache) = SESSIONS_CACHE.get() {
    if let Ok(guard) = cache.lock() {
      if let Some((at, page)) = guard.get(account_uuid) {
        if at.elapsed() < SESSIONS_TTL {
          eprintln!(
            "[muse-threads] 命中缓存（{} 条，truncated={}）",
            page.sessions.len(),
            page.truncated
          );
          return Ok(page.clone());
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

  let mut pages: Vec<(String, Vec<SessionInfo>)> = Vec::new();
  let mut note: Option<String> = None;
  let mut first_err: Option<String> = None;
  for (index, (view, path)) in session_paths().into_iter().enumerate() {
    if index > 0 {
      tokio::time::sleep(SESSION_PAGE_GAP).await;
    }
    let at = Instant::now();
    match conn
      .unary_json(0, "GET", &path, &[], Duration::from_secs(15))
      .await
    {
      Ok((status, value)) => {
        if !(200..300).contains(&status) {
          let msg = format!("上游 {path} HTTP {status}：{}", snippet(&value));
          eprintln!(
            "[muse-threads] page view={view} HTTP {status} rows=0 {}ms（{msg}）",
            at.elapsed().as_millis()
          );
          note.get_or_insert(msg.clone());
          first_err.get_or_insert(msg);
          continue;
        }
        let rows = sessions_from_value(&value);
        eprintln!(
          "[muse-threads] page view={view} HTTP {status} rows={} archived={} {}ms",
          rows.len(),
          rows.iter().filter(|r| r.archived).count(),
          at.elapsed().as_millis()
        );
        if view == "active" {
          // 字段名只在第一页打一次（只打 key，不打值）。
          if let Some(first) = value
            .get("result")
            .and_then(|r| r.get("sessions"))
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_object())
          {
            let keys: Vec<&str> = first.keys().map(String::as_str).collect();
            eprintln!("[muse-threads] session 字段: {}", keys.join(", "));
          }
        }
        pages.push((view.to_string(), rows));
      }
      Err(err) => {
        eprintln!(
          "[muse-threads] page view={view} 失败 {}ms：{err}",
          at.elapsed().as_millis()
        );
        let msg = format!("view={view} 拉取失败：{err}");
        note.get_or_insert(msg.clone());
        first_err.get_or_insert(msg);
      }
    }
  }
  if pages.is_empty() {
    return Err(first_err.unwrap_or_else(|| "上游会话列表为空响应".to_string()));
  }

  let (rows, hit_cap) = merge_pages(pages);
  if hit_cap && note.is_none() {
    note = Some(format!(
      "超出 {SESSION_TOTAL_CAP} 条上限，只取前 {SESSION_TOTAL_CAP} 条"
    ));
  }
  let page = SessionPage {
    truncated: note.is_some(),
    note,
    sessions: rows,
  };
  eprintln!(
    "[muse-threads] 合并 {} 条（truncated={}）总耗时 {}ms",
    page.sessions.len(),
    page.truncated,
    started.elapsed().as_millis()
  );
  let cache = SESSIONS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
  if let Ok(mut guard) = cache.lock() {
    guard.insert(account_uuid.to_string(), (Instant::now(), page.clone()));
  }
  Ok(page)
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

  fn row(id: &str, archived: bool) -> SessionInfo {
    SessionInfo {
      id: id.to_string(),
      title: id.to_string(),
      snippet: String::new(),
      archived,
      pinned: false,
      unread: 0,
      is_primary: false,
      is_thread: true,
      updated_at: Some(1),
      can_send_messages: true,
      read_only_reason: None,
      channel: None,
      peer_muse: None,
      parent_id: None,
    }
  }

  #[test]
  fn merge_pages_dedupes_active_first() {
    let active = vec![row("a", false), row("b", false)];
    let archived = vec![row("b", true), row("c", true)];
    let (rows, capped) = merge_pages(vec![
      ("active".into(), active),
      ("archived".into(), archived),
    ]);
    assert_eq!(
      rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
      vec!["a", "b", "c"]
    );
    // 先到的赢：b 保持 active 页里的非归档标记
    assert!(!rows[1].archived);
    assert!(rows[2].archived);
    assert!(!capped);
  }

  #[test]
  fn merge_pages_flags_cap_at_500() {
    let rows: Vec<SessionInfo> = (0..600).map(|i| row(&format!("s{i}"), false)).collect();
    let (merged, capped) = merge_pages(vec![("active".into(), rows)]);
    assert_eq!(merged.len(), SESSION_TOTAL_CAP);
    assert!(capped);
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

  fn keys_of(obj: &serde_json::Value) -> String {
    match obj.as_object() {
      Some(map) => map.keys().cloned().collect::<Vec<_>>().join(","),
      None => format!("<{}>", kind_of(obj)),
    }
  }

  fn kind_of(v: &serde_json::Value) -> &'static str {
    match v {
      serde_json::Value::Null => "null",
      serde_json::Value::Bool(_) => "bool",
      serde_json::Value::Number(_) => "number",
      serde_json::Value::String(_) => "string",
      serde_json::Value::Array(_) => "array",
      serde_json::Value::Object(_) => "object",
    }
  }

  /// 顶层 / result / data 里跟分页有关的标量字段，逐个打出来（有就报值，没有就报 absent）。
  fn report_paging_fields(tag: &str, obj: &serde_json::Value) {
    const WANT: &[&str] = &[
      "total",
      "total_count",
      "count",
      "has_more",
      "hasMore",
      "next_cursor",
      "nextCursor",
      "cursor",
      "next_page",
      "next",
      "offset",
      "limit",
      "page",
      "page_size",
      "pageSize",
      "prev_cursor",
      "archived_count",
    ];
    let mut hits: Vec<String> = Vec::new();
    for key in WANT {
      if let Some(v) = obj.get(*key) {
        hits.push(format!(
          "{key}={}",
          serde_json::to_string(v).unwrap_or_default()
        ));
      }
    }
    println!(
      "[probe] {tag} paging-fields: {}",
      if hits.is_empty() {
        "absent（一个都没有）".to_string()
      } else {
        hits.join(" ")
      }
    );
  }

  fn report_list(tag: &str, value: &serde_json::Value) {
    let rows = sessions_from_value(value);
    let arr_len = ["sessions"]
      .iter()
      .find_map(|k| value.get(*k))
      .and_then(|v| v.as_array())
      .map(Vec::len)
      .or_else(|| value.as_array().map(Vec::len));
    println!(
      "[probe] {tag} parsed={} raw_sessions_len={:?} archived={} pinned={} primary={} thread={} unread_sum={}",
      rows.len(),
      arr_len,
      rows.iter().filter(|r| r.archived).count(),
      rows.iter().filter(|r| r.pinned).count(),
      rows.iter().filter(|r| r.is_primary).count(),
      rows.iter().filter(|r| r.is_thread).count(),
      rows.iter().map(|r| r.unread).sum::<i64>(),
    );
  }

  #[test]
  #[ignore]
  fn probe_real_sessions() {
    let dir = app_dir();
    let store =
      Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
    crate::net::egress::set_allow_direct(store.settings().allow_direct);
    let accounts: Vec<_> = store
      .list_accounts()
      .expect("list")
      .into_iter()
      .filter(|a| a.cookie_fingerprint.is_some())
      .collect();
    println!("[probe] 已登录账号 {} 个", accounts.len());

    let rt = tokio::runtime::Runtime::new().expect("rt");
    for account in accounts {
      let cookie = store.cookie(&account.id).expect("cookie").expect("empty");
      let proxy = account
        .proxy_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| Url::parse(s).expect("proxy"));
      let label = account.alias.clone();
      let account_id = account.id.clone();
      rt.block_on(async move {
        println!("\n===== account {account_id} | {label} =====");
        let client = build_protocol_http_client(proxy.as_ref(), 20).expect("client");
        let mut conn =
          match legacy::connect_muse_noise(&client, &account_id, proxy.as_ref(), &cookie).await {
            ProtocolOutcome::Ok(conn) => conn,
            other => {
              println!("[probe] connect 失败: {}", outcome_label(&other));
              return;
            }
          };
        println!("[probe] connected");

        // 1) 基准请求：完整响应原文（截到 8KB）+ 顶层/包装层字段
        let t0 = Instant::now();
        match conn
          .unary_json(0, "GET", "/api/session/list", &[], Duration::from_secs(12))
          .await
        {
          Ok((status, value)) => {
            let text = value.to_string();
            println!(
              "[probe] GET /api/session/list -> HTTP {status} bytes={} {}ms",
              text.len(),
              t0.elapsed().as_millis()
            );
            println!("[probe] root: {} => {}", kind_of(&value), keys_of(&value));
            report_paging_fields("root", &value);
            for wrapper in ["result", "data"] {
              if let Some(inner) = value.get(wrapper) {
                println!("[probe] {wrapper}: {} => {}", kind_of(inner), keys_of(inner));
                report_paging_fields(wrapper, inner);
                if let Some(nested) = inner.get("data") {
                  println!(
                    "[probe] {wrapper}.data: {} => {}",
                    kind_of(nested),
                    keys_of(nested)
                  );
                  report_paging_fields("result.data", nested);
                }
              }
            }
            report_list("base", &value);
            // 每行原样打出来：can_send_messages / read_only_reason / channel / peer_muse
            // 的真实类型必须看一眼，不许猜。
            if let Some(arr) = value
              .get("result")
              .and_then(|r| r.get("sessions"))
              .and_then(|v| v.as_array())
            {
              for (i, row) in arr.iter().enumerate() {
                println!(
                  "[probe] ROW[{i}] = {}",
                  row.to_string().chars().take(1600).collect::<String>()
                );
              }
            }
            println!(
              "[probe] body(8000)= {}",
              text.chars().take(8000).collect::<String>()
            );
          }
          Err(err) => println!("[probe] GET /api/session/list err: {err}"),
        }

        // 2) 分页参数试探：只读 GET，逐个记 HTTP 与条数
        for path in [
          "/api/session/list?limit=100",
          "/api/session/list?limit=100&offset=0",
          "/api/session/list?cursor=",
          "/api/session/list?page=1",
          "/api/session/list?before=",
          "/api/session/list?include_archived=true",
          // 网页端真实调用（chunk 0_49wqtium4po.js）经 GET 参数序列化后的形态：
          "/api/session/list?include_peer_sidechats=true",
          "/api/session/list?include_peer_sidechats=true&view=archived",
          "/api/session/list?view=archived",
          "/api/session/list?view=default",
        ] {
          let t = Instant::now();
          match conn
            .unary_json(0, "GET", path, &[], Duration::from_secs(12))
            .await
          {
            Ok((status, value)) => {
              let parsed = sessions_from_value(&value).len();
              let text = value.to_string();
              println!(
                "[probe] VARIANT {path} -> HTTP {status} parsed={parsed} bytes={} {}ms head={}",
                text.len(),
                t.elapsed().as_millis(),
                text.chars().take(220).collect::<String>()
              );
            }
            Err(err) => println!("[probe] VARIANT {path} err: {err}"),
          }
        }

        // 2b) 带 peer sidechats 的那一页：只读会话的字段原样打出来
        match conn
          .unary_json(
            0,
            "GET",
            "/api/session/list?include_peer_sidechats=true",
            &[],
            Duration::from_secs(12),
          )
          .await
        {
          Ok((status, value)) => {
            if let Some(arr) = value
              .get("result")
              .and_then(|r| r.get("sessions"))
              .and_then(|v| v.as_array())
            {
              println!("[probe] PEER 页 HTTP {status} rows={}", arr.len());
              for (i, row) in arr.iter().enumerate() {
                println!(
                  "[probe] PEER[{i}] = {}",
                  row.to_string().chars().take(1200).collect::<String>()
                );
              }
            }
          }
          Err(err) => println!("[probe] PEER 页 err: {err}"),
        }

        // 3) 网页端真实调用点带的 body（照抄 chunk 0_49wqtium4po.js：
        //    sessions.list {include_peer_sidechats:true} / {...,view:"archived"}）
        for (tag, body) in [
          (
            "body{include_peer_sidechats}",
            br#"{"include_peer_sidechats":true}"#.as_slice(),
          ),
          (
            "body{include_peer_sidechats,view:archived}",
            br#"{"include_peer_sidechats":true,"view":"archived"}"#.as_slice(),
          ),
          (
            "body{view:archived}",
            br#"{"view":"archived"}"#.as_slice(),
          ),
        ] {
          let t = Instant::now();
          match conn
            .unary_json(0, "GET", "/api/session/list", body, Duration::from_secs(12))
            .await
          {
            Ok((status, value)) => {
              let rows = sessions_from_value(&value);
              let ids: Vec<String> = rows
                .iter()
                .map(|r| r.id.chars().take(8).collect::<String>())
                .collect();
              println!(
                "[probe] {tag} -> HTTP {status} parsed={} archived={} pinned={} bytes={} {}ms ids=[{}]",
                rows.len(),
                rows.iter().filter(|r| r.archived).count(),
                rows.iter().filter(|r| r.pinned).count(),
                value.to_string().len(),
                t.elapsed().as_millis(),
                ids.join(" ")
              );
              if value.to_string().len() < 1200 {
                println!("[probe] {tag} body= {}", value);
              }
            }
            Err(err) => println!("[probe] {tag} err: {err}"),
          }
        }
      });
    }
  }
}

/// 真机探针：把 muse.ai 自己的前端 chunk 抓下来 grep `session/list`，
/// 看网页端到底怎么调这个列表（带没带 query/body、旁边有没有 pageParam）。
///   cargo test --lib threads::probe::probe_web_chunks -- --ignored --nocapture
#[cfg(test)]
mod probe_chunks {
  use super::probe_helpers::*;
  use super::*;
  use crate::store::Store;

  #[test]
  #[ignore]
  fn probe_web_chunks() {
    let dir = app_dir();
    let store =
      Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
    crate::net::egress::set_allow_direct(store.settings().allow_direct);
    let account = store
      .list_accounts()
      .expect("list")
      .into_iter()
      .filter(|a| a.cookie_fingerprint.is_some())
      .find(|a| a.id.starts_with("c3e92cb7"))
      .expect("没有 Muse 账号");
    let cookie = store.cookie(&account.id).expect("cookie").expect("empty");
    let rt = tokio::runtime::Runtime::new().expect("rt");
    rt.block_on(async move {
      let client = build_protocol_http_client(None, 25).expect("client");
      let html = match client
        .get("https://muse.ai/")
        .header(reqwest::header::COOKIE, &cookie)
        .header(reqwest::header::ACCEPT, "text/html")
        .send()
        .await
      {
        Ok(r) => {
          let status = r.status().as_u16();
          let text = r.text().await.unwrap_or_default();
          println!("[chunks] GET / -> HTTP {status} html={}B", text.len());
          text
        }
        Err(e) => {
          println!("[chunks] GET / err: {e}");
          return;
        }
      };
      let paths = extract_next_assets(&html);
      println!("[chunks] 页面引用 js {} 个", paths.len());
      let needles = [
        "session/list",
        "session%2Flist",
        "/api/session",
        "pageParam",
        "useInfiniteQuery",
      ];
      let mut hits = 0usize;
      let out_dir = std::path::PathBuf::from("/tmp/muse-chunks");
      let _ = std::fs::create_dir_all(&out_dir);
      for path in paths.iter().take(120) {
        let url = format!("https://muse.ai{path}");
        let body = match client
          .get(&url)
          .header(reqwest::header::COOKIE, &cookie)
          .header(reqwest::header::ACCEPT, "*/*")
          .send()
          .await
        {
          Ok(r) => r.text().await.unwrap_or_default(),
          Err(_) => continue,
        };
        let name = path.rsplit('/').next().unwrap_or("chunk.js").to_string();
        let _ = std::fs::write(out_dir.join(name), &body);
        for needle in needles {
          let mut from = 0usize;
          while let Some(rel) = body[from..].find(needle) {
            let at = from + rel;
            let lo = at.saturating_sub(200);
            let hi = (at + 260).min(body.len());
            let lo = floor_boundary(&body, lo);
            println!(
              "[chunks] HIT {needle} in {path} @{at}: …{}…",
              body[lo..hi].replace('\n', " ")
            );
            hits += 1;
            from = at + needle.len();
            if hits > 40 {
              return;
            }
          }
        }
      }
      println!("[chunks] 命中片段 {hits} 处（chunk 已落盘 /tmp/muse-chunks）");
    });
  }
}

#[cfg(test)]
mod probe_helpers {
  use std::path::PathBuf;

  pub fn app_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
      .join("Library/Application Support/com.rickylau.musemanager")
  }

  pub fn floor_boundary(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
      i -= 1;
    }
    i
  }

  /// 从 HTML 里挑出 `/_next/...` 与 `/static/...` 的 .js 资源（去重，保留顺序）。
  pub fn extract_next_assets(html: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for needle in ["/_next/", "static/chunks/"] {
      let mut i = 0usize;
      while let Some(rel) = html[i..].find(needle) {
        let start = i + rel;
        if needle == "static/chunks/"
          && !html[..start].ends_with("/_next/")
          && !html[..start].ends_with("/")
        {
          i = start + needle.len();
          continue;
        }
        let rest = &html[start..];
        let end = rest
          .find(['"', '\'', ')', ' ', '\n', '\\', '?'])
          .unwrap_or(rest.len());
        let path = &rest[..end];
        if path.ends_with(".js") || path.ends_with(".mjs") {
          let full = if path.starts_with('/') {
            path.to_string()
          } else {
            format!("/{path}")
          };
          if !out.contains(&full) {
            out.push(full);
          }
        }
        i = start + end.max(1);
      }
    }
    out
  }
}
