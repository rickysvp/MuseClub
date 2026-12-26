//! SQLite 存储：3 张表 + 迁移骨架（v3：账号头像落盘路径、登录 store uuid）。
//!
//! 设计要点（对照方案第四节）：
//! - 高频字段直接建列，不做「整行 JSON blob」，迁移用 `user_version`。
//! - cookie 只以密文 BLOB 落库，`strings accounts.db` 搜不到明文。
//! - 连接只有一条，用 `Mutex<Connection>` 守住；WAL + synchronous=NORMAL。

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::crypto::FieldCipher;

const SCHEMA_VERSION: i64 = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
  pub id: String,
  pub alias: String,
  pub proxy_url: Option<String>,
  /// cookie 头的不可逆指纹（sha256 前 8 字符），只用于在 UI 上区分「这是不是同一个 cookie」。
  #[serde(default)]
  pub cookie_fingerprint: Option<String>,
  pub auth_state: String,
  /// 用户在界面上手动暂停了这个账号（暂停后不发送、不自动刷新状态）。
  #[serde(default)]
  pub paused: bool,
  pub quota_used: Option<i64>,
  pub quota_total: Option<i64>,
  pub quota_reset_at: Option<i64>,
  pub last_checked_at: Option<i64>,
  pub created_at: i64,
  /// 真头像落盘后的绝对路径；上游没有头像就是 `None`（UI 什么都不画，不造假）。
  #[serde(default)]
  pub avatar_path: Option<String>,
  /// 这个账号登录时用的 WKWebsiteDataStore uuid（头像第三条路要复用同一个 store）。
  #[serde(default)]
  pub store_uuid: Option<String>,
}

/// 一条回复里的媒体（图片/视频/文件）。
///
/// `path` 是本机落盘缓存后的绝对路径（前端用 `convertFileSrc` 渲染）；
/// `url` 是上游原始地址，只在落盘失败时作为回退（前端不会直接加载它，
/// 因为那需要 cookie，且会把本机 IP 暴露给 CDN）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MediaItem {
  pub kind: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub mime: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub size_bytes: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub path: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
  pub id: String,
  pub account_id: String,
  pub thread_id: String,
  pub role: String,
  pub content: String,
  /// 老库/老行是 NULL，读出来就是 None。
  #[serde(default)]
  pub media: Option<Vec<MediaItem>>,
  /// 消息里内嵌的交互卡（`option` 选项卡）。老行是 NULL。
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub widgets: Option<Vec<crate::muse::types::ChatWidget>>,
  pub created_at: i64,
  /// 投递状态：`pending`（已落库、上游还没接受）/ `sent` / `failed`。
  /// 老行由迁移补成 `sent`——v9 之前没有这个维度，那些行确实发出去过。
  #[serde(default = "default_state")]
  pub state: String,
}

fn default_state() -> String {
  "sent".to_string()
}

/// 合法状态值；收到别的一律当 `sent`，避免 UI 出现没定义过的分支。
fn normalize_state(state: &str) -> &'static str {
  match state {
    "pending" => "pending",
    "failed" => "failed",
    _ => "sent",
  }
}

fn row_to_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
  let media: Option<String> = row.get(6)?;
  let widgets: Option<String> = row.get(8).unwrap_or(None);
  Ok(Message {
    id: row.get(0)?,
    account_id: row.get(1)?,
    thread_id: row.get(2)?,
    role: row.get(3)?,
    content: row.get(4)?,
    // 老行 media 是 NULL；解析失败也不能让整条历史读不出来。
    media: media.and_then(|raw| serde_json::from_str::<Vec<MediaItem>>(&raw).ok()),
    widgets: widgets.and_then(|raw| {
      serde_json::from_str::<Vec<crate::muse::types::ChatWidget>>(&raw)
        .ok()
        .filter(|v: &Vec<_>| !v.is_empty())
    }),
    created_at: row.get(5)?,
    state: row.get(7).unwrap_or_else(|_| "sent".to_string()),
  })
}

/// 一个本地 thread 的概况（会话切换器用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRow {
  pub thread_id: String,
  pub message_count: i64,
  pub last_at: i64,
  pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
  pub poll_interval_minutes: u32,
  pub global_concurrency: u32,
  /// 没有配置出口的账号是否允许直连。debug 构建默认开（本地自测要能跑），
  /// release 构建默认关（生产 fail-closed）。也可以被 `MUSE_ALLOW_DIRECT` 覆盖。
  pub allow_direct: bool,
}

impl Default for Settings {
  fn default() -> Self {
    Self {
      poll_interval_minutes: 15,
      global_concurrency: 1,
      allow_direct: cfg!(debug_assertions),
    }
  }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
  pub poll_interval_minutes: Option<u32>,
  pub global_concurrency: Option<u32>,
  pub allow_direct: Option<bool>,
}

pub struct Store {
  conn: Mutex<Connection>,
  cipher: FieldCipher,
}

fn map_err<E: std::fmt::Display>(err: E) -> String {
  err.to_string()
}

/// cookie 头 → 不可逆指纹（sha256 前 8 个 hex 字符）。同一个 cookie 永远同一个指纹。
pub fn cookie_fingerprint(cookie: &str) -> String {
  use sha2::{Digest, Sha256};
  let mut hasher = Sha256::new();
  hasher.update(cookie.trim().as_bytes());
  let digest = hasher.finalize();
  digest[..4].iter().map(|b| format!("{b:02x}")).collect()
}

impl Store {
  pub fn open(db_path: &Path, key_path: &Path) -> Result<Self, String> {
    if let Some(parent) = db_path.parent() {
      std::fs::create_dir_all(parent).map_err(map_err)?;
    }
    let conn = Connection::open(db_path).map_err(map_err)?;
    conn
      .pragma_update(None, "journal_mode", "WAL")
      .map_err(map_err)?;
    conn
      .pragma_update(None, "synchronous", "NORMAL")
      .map_err(map_err)?;
    conn
      .pragma_update(None, "foreign_keys", "ON")
      .map_err(map_err)?;
    migrate(&conn)?;
    // 进程重启后不会有 turn 在跑：上次没等到回包的 `pending` 一律算失败，界面给重试。
    conn
      .execute(
        "UPDATE messages SET state = 'failed' WHERE state = 'pending'",
        [],
      )
      .map_err(map_err)?;
    let cipher = FieldCipher::load_or_create(key_path).map_err(|e| e.to_string())?;
    Ok(Self {
      conn: Mutex::new(conn),
      cipher,
    })
  }

  #[cfg(test)]
  pub fn open_in_memory() -> Result<Self, String> {
    let conn = Connection::open_in_memory().map_err(map_err)?;
    migrate(&conn)?;
    let dir = std::env::temp_dir().join(format!("mm-key-{}", uuid::Uuid::new_v4()));
    let cipher = FieldCipher::load_or_create(&super::crypto::default_key_path(&dir))
      .map_err(|e| e.to_string())?;
    Ok(Self {
      conn: Mutex::new(conn),
      cipher,
    })
  }

  fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
    match self.conn.lock() {
      Ok(guard) => guard,
      Err(poisoned) => poisoned.into_inner(),
    }
  }

  pub fn list_accounts(&self) -> Result<Vec<Account>, String> {
    let conn = self.lock();
    let mut stmt = conn
      .prepare(
        "SELECT id, alias, proxy_url, auth_state, paused, quota_used, quota_total, quota_reset_at, \
         last_checked_at, created_at, cookie_enc, avatar_path, store_uuid \
         FROM accounts ORDER BY created_at ASC",
      )
      .map_err(map_err)?;
    let rows = stmt
      .query_map([], |row| {
        let account = Account {
          id: row.get(0)?,
          alias: row.get(1)?,
          proxy_url: row.get(2)?,
          cookie_fingerprint: None,
          auth_state: row.get(3)?,
          paused: row.get::<_, Option<i64>>(4)?.unwrap_or(0) != 0,
          quota_used: row.get(5)?,
          quota_total: row.get(6)?,
          quota_reset_at: row.get(7)?,
          last_checked_at: row.get(8)?,
          created_at: row.get(9)?,
          avatar_path: row.get(11)?,
          store_uuid: row.get(12)?,
        };
        let blob: Option<Vec<u8>> = row.get(10)?;
        Ok((account, blob))
      })
      .map_err(map_err)?;
    let mut out = Vec::new();
    for row in rows {
      let (mut account, blob) = row.map_err(map_err)?;
      // 指纹要求「能解密」才给：解不开就当没有（不要在这里把 cookie 泄漏成错误信息）。
      account.cookie_fingerprint = blob
        .and_then(|raw| self.cipher.open(&raw).ok())
        .map(|cookie| cookie_fingerprint(&cookie));
      out.push(account);
    }
    Ok(out)
  }

  pub fn get_account(&self, id: &str) -> Result<Option<Account>, String> {
    Ok(self.list_accounts()?.into_iter().find(|a| a.id == id))
  }

  /// 只在「要用」的时候解密 cookie（不参与列表序列化）。
  pub fn cookie(&self, id: &str) -> Result<Option<String>, String> {
    let conn = self.lock();
    let blob: Option<Vec<u8>> = conn
      .query_row(
        "SELECT cookie_enc FROM accounts WHERE id = ?1",
        [id],
        |row| row.get(0),
      )
      .optional()
      .map_err(map_err)?;
    match blob {
      None => Ok(None),
      Some(raw) => self
        .cipher
        .open(&raw)
        .map(Some)
        .map_err(|e| format!("读取账号 cookie 失败: {e}")),
    }
  }

  pub fn insert_account(
    &self,
    alias: &str,
    cookie: &str,
    proxy_url: &str,
    store_uuid: Option<&str>,
  ) -> Result<Account, String> {
    // 空字符串统一落成 NULL：UI 侧「没有出口」就是 null，不是 ""。
    let proxy_url = proxy_url.trim();
    let proxy_url: Option<&str> = if proxy_url.is_empty() {
      None
    } else {
      Some(proxy_url)
    };
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_ms();
    let store_uuid = store_uuid.map(str::trim).filter(|s| !s.is_empty());
    let sealed = self
      .cipher
      .seal(cookie)
      .map_err(|e| format!("加密 cookie 失败: {e}"))?;
    {
      let conn = self.lock();
      conn
        .execute(
          "INSERT INTO accounts (id, alias, cookie_enc, proxy_url, auth_state, created_at, store_uuid) \
           VALUES (?1, ?2, ?3, ?4, 'unknown', ?5, ?6)",
          params![id, alias, sealed, proxy_url, now, store_uuid],
        )
        .map_err(map_err)?;
    }
    self
      .get_account(&id)?
      .ok_or_else(|| "账号写入后读不到".to_string())
  }

  /// 头像落盘后把路径写回账号；`None` = 上游没有头像（清掉旧值，别留过期文件路径）。
  pub fn set_avatar_path(&self, id: &str, path: Option<&str>) -> Result<(), String> {
    let conn = self.lock();
    conn
      .execute(
        "UPDATE accounts SET avatar_path = ?2 WHERE id = ?1",
        params![id, path],
      )
      .map_err(map_err)?;
    Ok(())
  }

  pub fn update_account(
    &self,
    id: &str,
    alias: Option<&str>,
    cookie: Option<&str>,
    proxy_url: Option<&str>,
  ) -> Result<Account, String> {
    let sealed = match cookie {
      Some(raw) => Some(
        self
          .cipher
          .seal(raw)
          .map_err(|e| format!("加密 cookie 失败: {e}"))?,
      ),
      None => None,
    };
    {
      let conn = self.lock();
      if let Some(alias) = alias {
        conn
          .execute(
            "UPDATE accounts SET alias = ?2 WHERE id = ?1",
            params![id, alias],
          )
          .map_err(map_err)?;
      }
      if let Some(raw) = sealed {
        conn
          .execute(
            "UPDATE accounts SET cookie_enc = ?2 WHERE id = ?1",
            params![id, raw],
          )
          .map_err(map_err)?;
      }
      if let Some(proxy) = proxy_url {
        let proxy = proxy.trim();
        let proxy: Option<&str> = if proxy.is_empty() { None } else { Some(proxy) };
        conn
          .execute(
            "UPDATE accounts SET proxy_url = ?2 WHERE id = ?1",
            params![id, proxy],
          )
          .map_err(map_err)?;
      }
    }
    self
      .get_account(id)?
      .ok_or_else(|| format!("账号 {id} 不存在"))
  }

  pub fn delete_account(&self, id: &str) -> Result<(), String> {
    let mut conn = self.lock();
    let tx = conn.transaction().map_err(map_err)?;
    tx.execute("DELETE FROM messages WHERE account_id = ?1", [id])
      .map_err(map_err)?;
    tx.execute("DELETE FROM accounts WHERE id = ?1", [id])
      .map_err(map_err)?;
    tx.commit().map_err(map_err)
  }

  pub fn set_status(
    &self,
    id: &str,
    auth_state: &str,
    quota_used: Option<i64>,
    quota_total: Option<i64>,
    quota_reset_at: Option<i64>,
  ) -> Result<(), String> {
    let conn = self.lock();
    conn
      .execute(
        "UPDATE accounts SET auth_state = ?2, quota_used = ?3, quota_total = ?4, \
         quota_reset_at = ?5, last_checked_at = ?6 WHERE id = ?1",
        params![
          id,
          auth_state,
          quota_used,
          quota_total,
          quota_reset_at,
          now_ms()
        ],
      )
      .map_err(map_err)?;
    Ok(())
  }

  pub fn append_message(
    &self,
    account_id: &str,
    thread_id: &str,
    role: &str,
    content: &str,
  ) -> Result<Message, String> {
    self.append_message_with_media(account_id, thread_id, role, content, None)
  }

  pub fn append_message_with_media(
    &self,
    account_id: &str,
    thread_id: &str,
    role: &str,
    content: &str,
    media: Option<&[MediaItem]>,
  ) -> Result<Message, String> {
    self.append_message_full(account_id, thread_id, role, content, media, "sent")
  }

  /// 带投递状态的落库：用户消息先落 `pending`，上游接受后改 `sent`，被拒改 `failed`。
  pub fn append_message_full(
    &self,
    account_id: &str,
    thread_id: &str,
    role: &str,
    content: &str,
    media: Option<&[MediaItem]>,
    state: &str,
  ) -> Result<Message, String> {
    let media_json = match media {
      Some(items) if !items.is_empty() => Some(serde_json::to_string(items).map_err(map_err)?),
      _ => None,
    };
    let msg = Message {
      id: uuid::Uuid::new_v4().to_string(),
      account_id: account_id.to_string(),
      thread_id: thread_id.to_string(),
      role: role.to_string(),
      content: content.to_string(),
      media: media
        .filter(|items| !items.is_empty())
        .map(|items| items.to_vec()),
      widgets: None,
      created_at: now_ms(),
      state: normalize_state(state).to_string(),
    };
    let conn = self.lock();
    conn
      .execute(
        "INSERT INTO messages (id, account_id, thread_id, role, content, media, created_at, state) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
          msg.id,
          msg.account_id,
          msg.thread_id,
          msg.role,
          msg.content,
          media_json,
          msg.created_at,
          msg.state
        ],
      )
      .map_err(map_err)?;
    Ok(msg)
  }

  /// 按上游 `message_id` 幂等写入（补拉历史用）。
  ///
  /// 同一条上游消息反复同步只会覆盖同一行，不会重复堆消息；`id` 由调用方
  /// 用 `up:<message_id>` 约定，和本地发送生成的 UUID 天然区分开。
  #[allow(clippy::too_many_arguments)]
  pub fn upsert_upstream_message(
    &self,
    id: &str,
    account_id: &str,
    thread_id: &str,
    role: &str,
    content: &str,
    media: Option<&[MediaItem]>,
    widgets: Option<&[crate::muse::types::ChatWidget]>,
    created_at: i64,
  ) -> Result<(), String> {
    let media_json = match media {
      Some(items) if !items.is_empty() => Some(serde_json::to_string(items).map_err(map_err)?),
      _ => None,
    };
    let widgets_json = match widgets {
      Some(items) if !items.is_empty() => Some(serde_json::to_string(items).map_err(map_err)?),
      _ => None,
    };
    let conn = self.lock();
    conn
      .execute(
        "INSERT INTO messages (id, account_id, thread_id, role, content, media, widgets, created_at, state) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'sent') \
         ON CONFLICT(id) DO UPDATE SET \
           content = excluded.content, \
           media = COALESCE(excluded.media, messages.media), \
           widgets = COALESCE(excluded.widgets, messages.widgets), \
           created_at = excluded.created_at, \
           state = 'sent'",
        params![
          id,
          account_id,
          thread_id,
          role,
          content,
          media_json,
          widgets_json,
          created_at
        ],
      )
      .map_err(map_err)?;
    Ok(())
  }

  /// 只改状态，不动内容与时间（重试时也用它把 `failed` 改回 `pending`）。
  pub fn set_message_state(&self, id: &str, state: &str) -> Result<(), String> {
    let conn = self.lock();
    conn
      .execute(
        "UPDATE messages SET state = ?1 WHERE id = ?2",
        params![normalize_state(state), id],
      )
      .map_err(map_err)?;
    Ok(())
  }

  /// 重试要用：按 id 取出那条用户消息（内容和线程都得原样重发）。
  pub fn get_message(&self, id: &str) -> Result<Option<Message>, String> {
    let conn = self.lock();
    let mut stmt = conn
      .prepare(
        "SELECT id, account_id, thread_id, role, content, created_at, media, state, widgets \
         FROM messages WHERE id = ?1",
      )
      .map_err(map_err)?;
    let mut rows = stmt
      .query_map(params![id], row_to_message)
      .map_err(map_err)?;
    match rows.next() {
      Some(row) => row.map(Some).map_err(map_err),
      None => Ok(None),
    }
  }

  /// 本地有哪些 thread（会话切换器的左半边）。纯 SQL，不联网。
  pub fn list_threads(&self, account_id: &str) -> Result<Vec<ThreadRow>, String> {
    let conn = self.lock();
    let mut stmt = conn
      .prepare(
        "SELECT thread_id, COUNT(*), MAX(created_at), \
           COALESCE((SELECT SUBSTR(m2.content, 1, 80) FROM messages m2 \
             WHERE m2.account_id = m.account_id AND m2.thread_id = m.thread_id \
             ORDER BY m2.created_at ASC LIMIT 1), '') \
         FROM messages m WHERE account_id = ?1 GROUP BY thread_id ORDER BY MAX(created_at) DESC",
      )
      .map_err(map_err)?;
    let rows = stmt
      .query_map([account_id], |row| {
        Ok(ThreadRow {
          thread_id: row.get(0)?,
          message_count: row.get(1)?,
          last_at: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
          preview: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
        })
      })
      .map_err(map_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
  }

  /// 这个账号在本机落了多少条消息（左栏「本机消息」那一行）。
  pub fn account_message_count(&self, account_id: &str) -> Result<i64, String> {
    let conn = self.lock();
    conn
      .query_row(
        "SELECT COUNT(*) FROM messages WHERE account_id = ?1",
        [account_id],
        |row| row.get::<_, i64>(0),
      )
      .map_err(map_err)
  }

  /// 这个账号最近的几条消息（跨 thread），用于左栏「最近」三行。
  pub fn recent_messages(&self, account_id: &str, limit: usize) -> Result<Vec<Message>, String> {
    let conn = self.lock();
    let mut stmt = conn
      .prepare(
        "SELECT id, account_id, thread_id, role, content, created_at, media, state, widgets FROM messages \
         WHERE account_id = ?1 ORDER BY created_at DESC LIMIT ?2",
      )
      .map_err(map_err)?;
    let rows = stmt
      .query_map(params![account_id, limit as i64], row_to_message)
      .map_err(map_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
  }

  pub fn set_paused(&self, id: &str, paused: bool) -> Result<Account, String> {
    {
      let conn = self.lock();
      conn
        .execute(
          "UPDATE accounts SET paused = ?2 WHERE id = ?1",
          params![id, i64::from(paused)],
        )
        .map_err(map_err)?;
    }
    self
      .get_account(id)?
      .ok_or_else(|| format!("账号 {id} 不存在"))
  }

  pub fn list_messages(
    &self,
    account_id: &str,
    thread_id: &str,
    limit: usize,
  ) -> Result<Vec<Message>, String> {
    let conn = self.lock();
    let mut stmt = conn
      .prepare(
        "SELECT id, account_id, thread_id, role, content, created_at, media, state, widgets FROM messages \
         WHERE account_id = ?1 AND thread_id = ?2 ORDER BY created_at ASC LIMIT ?3",
      )
      .map_err(map_err)?;
    let rows = stmt
      .query_map(params![account_id, thread_id, limit as i64], row_to_message)
      .map_err(map_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(map_err)
  }

  pub fn settings(&self) -> Settings {
    let mut settings = Settings::default();
    let conn = self.lock();
    let mut stmt = match conn.prepare("SELECT key, value FROM settings") {
      Ok(s) => s,
      Err(_) => return settings,
    };
    let rows = stmt.query_map([], |row| {
      Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    });
    if let Ok(rows) = rows {
      for row in rows.flatten() {
        match row.0.as_str() {
          "poll_interval_minutes" => {
            if let Ok(v) = row.1.parse::<u32>() {
              settings.poll_interval_minutes = v.clamp(5, 240);
            }
          }
          "global_concurrency" => {
            if let Ok(v) = row.1.parse::<u32>() {
              settings.global_concurrency = v.clamp(1, 3);
            }
          }
          "allow_direct" => {
            settings.allow_direct = row.1 == "1" || row.1.eq_ignore_ascii_case("true");
          }
          _ => {}
        }
      }
    }
    settings
  }

  pub fn set_settings(&self, patch: &SettingsPatch) -> Result<Settings, String> {
    let mut current = self.settings();
    if let Some(v) = patch.poll_interval_minutes {
      current.poll_interval_minutes = v.clamp(5, 240);
    }
    if let Some(v) = patch.global_concurrency {
      current.global_concurrency = v.clamp(1, 3);
    }
    if let Some(v) = patch.allow_direct {
      current.allow_direct = v;
    }
    {
      let conn = self.lock();
      for (key, value) in [
        (
          "poll_interval_minutes",
          current.poll_interval_minutes.to_string(),
        ),
        ("global_concurrency", current.global_concurrency.to_string()),
        (
          "allow_direct",
          if current.allow_direct { "1" } else { "0" }.to_string(),
        ),
      ] {
        conn
          .execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
          )
          .map_err(map_err)?;
      }
    }
    Ok(current)
  }

  /// 导出备份：不含 cookie / 代理密码（明文导出等于把账号送人）。
  pub fn export_backup(&self) -> Result<String, String> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Backup<'a> {
      schema_version: i64,
      exported_at: i64,
      settings: &'a Settings,
      accounts: Vec<serde_json::Value>,
    }
    let settings = self.settings();
    let accounts = self
      .list_accounts()?
      .into_iter()
      .map(|a| {
        serde_json::json!({
          "id": a.id,
          "alias": a.alias,
          "authState": a.auth_state,
          "quotaUsed": a.quota_used,
          "quotaTotal": a.quota_total,
          "createdAt": a.created_at,
          "hasEgress": a.proxy_url.is_some(),
          "cookieRedacted": true,
        })
      })
      .collect();
    serde_json::to_string_pretty(&Backup {
      schema_version: SCHEMA_VERSION,
      exported_at: now_ms(),
      settings: &settings,
      accounts,
    })
    .map_err(map_err)
  }
}

fn migrate(conn: &Connection) -> Result<(), String> {
  let version: i64 = conn
    .query_row("PRAGMA user_version", [], |row| row.get(0))
    .map_err(map_err)?;
  if version >= SCHEMA_VERSION {
    return Ok(());
  }
  if version < 1 {
    conn
      .execute_batch(
        "CREATE TABLE IF NOT EXISTS accounts (
            id TEXT PRIMARY KEY,
            alias TEXT NOT NULL,
            cookie_enc BLOB NOT NULL,
            proxy_url TEXT,
            auth_state TEXT NOT NULL DEFAULT 'unknown',
            quota_used INTEGER,
            quota_total INTEGER,
            quota_reset_at INTEGER,
            last_checked_at INTEGER,
            created_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS messages (
            id TEXT PRIMARY KEY,
            account_id TEXT NOT NULL,
            thread_id TEXT NOT NULL,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            created_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_msg ON messages(account_id, thread_id, created_at);
         CREATE TABLE IF NOT EXISTS settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
         );",
      )
      .map_err(map_err)?;
  }
  if version < 2 {
    // v2：消息带媒体（JSON），账号可暂停。老库就地 ALTER，数据不动。
    add_column_if_missing(conn, "messages", "media", "TEXT")?;
    add_column_if_missing(conn, "accounts", "paused", "INTEGER NOT NULL DEFAULT 0")?;
  }
  if version < 5 {
    // v5：消息带内嵌交互卡（JSON）。老行 NULL，表示那条消息没有卡片。
    add_column_if_missing(conn, "messages", "widgets", "TEXT")?;
  }
  if version < 4 {
    // v4：消息投递状态。加列幂等，既有行补 `sent`（它们确实发出去过）。
    add_column_if_missing(conn, "messages", "state", "TEXT NOT NULL DEFAULT 'sent'")?;
  }
  if version < 3 {
    // v3：账号头像落盘路径 + 登录时用的 data store uuid。加列幂等，既有行全为 NULL。
    add_column_if_missing(conn, "accounts", "avatar_path", "TEXT")?;
    add_column_if_missing(conn, "accounts", "store_uuid", "TEXT")?;
  }
  conn
    .pragma_update(None, "user_version", SCHEMA_VERSION)
    .map_err(map_err)
}

/// `ALTER TABLE … ADD COLUMN` 不是幂等的，先问一下表上有没有这一列。
fn add_column_if_missing(
  conn: &Connection,
  table: &str,
  column: &str,
  decl: &str,
) -> Result<(), String> {
  let mut stmt = conn
    .prepare(&format!("PRAGMA table_info({table})"))
    .map_err(map_err)?;
  let exists = stmt
    .query_map([], |row| row.get::<_, String>(1))
    .map_err(map_err)?
    .flatten()
    .any(|name| name == column);
  if exists {
    return Ok(());
  }
  conn
    .execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))
    .map_err(map_err)
}

pub fn now_ms() -> i64 {
  std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .map(|d| d.as_millis() as i64)
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn cookie_is_encrypted_in_db_file() {
    let store = Store::open_in_memory().unwrap();
    let account = store
      .insert_account(
        "主号",
        "session=PLAINTEXT_MARKER",
        "socks5h://u:p@127.0.0.1:1080",
        None,
      )
      .unwrap();
    assert_eq!(
      store.cookie(&account.id).unwrap().as_deref(),
      Some("session=PLAINTEXT_MARKER")
    );
    let conn = store.lock();
    let blob: Vec<u8> = conn
      .query_row(
        "SELECT cookie_enc FROM accounts WHERE id = ?1",
        [&account.id],
        |r| r.get(0),
      )
      .unwrap();
    assert!(
      !blob.windows(9).any(|w| w == b"PLAINTEXT"),
      "cookie 明文不得出现在密文里"
    );
  }

  #[test]
  fn settings_are_clamped() {
    let store = Store::open_in_memory().unwrap();
    let s = store
      .set_settings(&SettingsPatch {
        poll_interval_minutes: Some(1),
        global_concurrency: Some(9),
        allow_direct: Some(true),
      })
      .unwrap();
    assert_eq!(s.poll_interval_minutes, 5);
    assert_eq!(s.global_concurrency, 3);
    assert!(s.allow_direct);
  }

  #[test]
  fn cookie_fingerprint_is_stable_and_distinguishes_accounts() {
    let store = Store::open_in_memory().unwrap();
    let a = store.insert_account("a", "sid=AAA", "", None).unwrap();
    let b = store.insert_account("b", "sid=BBB", "", None).unwrap();
    assert_eq!(a.cookie_fingerprint, Some(cookie_fingerprint("sid=AAA")));
    assert_ne!(a.cookie_fingerprint, b.cookie_fingerprint);
    // 改 cookie 后指纹跟着变
    let updated = store
      .update_account(&a.id, None, Some("sid=CCC"), None)
      .unwrap();
    assert_eq!(
      updated.cookie_fingerprint,
      Some(cookie_fingerprint("sid=CCC"))
    );
  }

  /// 空代理要落成 NULL（UI 侧「没有出口」= null），不能留空字符串。
  #[test]
  fn empty_proxy_is_stored_as_null() {
    let store = Store::open_in_memory().unwrap();
    let account = store.insert_account("a", "c1", "   ", None).unwrap();
    assert_eq!(account.proxy_url, None);
    let cleared = store
      .update_account(&account.id, None, None, Some(""))
      .unwrap();
    assert_eq!(cleared.proxy_url, None);
  }

  #[test]
  fn messages_are_scoped_per_account_and_thread() {
    let store = Store::open_in_memory().unwrap();
    let a = store
      .insert_account("a", "c1", "socks5h://127.0.0.1:1080", None)
      .unwrap();
    let b = store
      .insert_account("b", "c2", "socks5h://127.0.0.1:1080", None)
      .unwrap();
    store.append_message(&a.id, "t1", "user", "hi a").unwrap();
    store.append_message(&b.id, "t1", "user", "hi b").unwrap();
    let rows = store.list_messages(&a.id, "t1", 50).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].content, "hi a");
  }

  #[test]
  fn delete_account_drops_messages() {
    let store = Store::open_in_memory().unwrap();
    let a = store
      .insert_account("a", "c1", "socks5h://127.0.0.1:1080", None)
      .unwrap();
    store.append_message(&a.id, "t", "user", "x").unwrap();
    store.delete_account(&a.id).unwrap();
    assert!(store.list_messages(&a.id, "t", 10).unwrap().is_empty());
    assert!(store.get_account(&a.id).unwrap().is_none());
  }
}
