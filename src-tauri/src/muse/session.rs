//! 账号会话：把「一个账号 = 一条出口 + 一份 cookie + 一把串行锁」落成一个对象。
//!
//! 上层（commands / scheduler）只碰这里，不直接碰移植过来的协议函数，
//! 这样 Task 1 裁剪协议层时，改动不会外溢到 UI。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::Mutex as AsyncMutex;
use url::Url;

use super::legacy::{self, MuseAccountStatus};
use super::types::{GroupMediaAttachment, ProtocolOutcome, ProtocolReply};
use crate::net::egress::EgressSpec;
use crate::store::db::MediaItem;

/// 同账号串行、不同账号并行的锁（对应旧实现的 `lock_muse_turn`）。
pub fn account_turn_lock(account_id: &str) -> Arc<AsyncMutex<()>> {
  static LOCKS: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();
  let key = account_id.trim().to_ascii_lowercase();
  let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
  let mut guard = match map.lock() {
    Ok(g) => g,
    Err(poisoned) => poisoned.into_inner(),
  };
  Arc::clone(
    guard
      .entry(key)
      .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
  )
}

/// 日志脱敏：任何 cookie / token 只保留前 6 位。
pub fn redact_secret(raw: &str) -> String {
  let trimmed = raw.trim();
  if trimmed.is_empty() {
    return "<empty>".to_string();
  }
  let head: String = trimmed.chars().take(6).collect();
  format!("{head}…({} chars)", trimmed.chars().count())
}

/// 一个账号的运行时视图。
#[derive(Clone)]
pub struct AccountSession {
  account_id: String,
  cookie: String,
  proxy: Option<Url>,
  egress_label: &'static str,
}

impl AccountSession {
  pub fn new(account_id: impl Into<String>, cookie: impl Into<String>, egress: EgressSpec) -> Self {
    Self {
      account_id: account_id.into(),
      cookie: cookie.into(),
      proxy: egress.proxy,
      egress_label: egress.adapter,
    }
  }

  pub fn account_id(&self) -> &str {
    &self.account_id
  }

  pub fn egress_label(&self) -> &'static str {
    self.egress_label
  }

  /// 这条会话是否在直连（没有出口）。
  pub fn is_direct(&self) -> bool {
    self.proxy.is_none()
  }

  fn proxy_ref(&self) -> Option<&Url> {
    self.proxy.as_ref()
  }

  /// 登录态检查（不建 WS，只打一个 HTTP）。
  pub async fn auth_check(&self) -> ProtocolOutcome<bool> {
    legacy::auth_check(self.proxy_ref(), &self.cookie).await
  }

  /// 额度 / 订阅状态。
  pub async fn status(&self) -> ProtocolOutcome<MuseAccountStatus> {
    legacy::fetch_account_status(self.proxy_ref(), &self.cookie).await
  }

  /// 发一条消息并流式回调。同账号内部串行。
  ///
  /// `session_id` 是上游 Muse 的会话 id：给了就发进那个会话（= 在 UI 上切到某个
  /// 会话/分支里说话），不给就让上游用当前默认会话。
  pub async fn send(
    &self,
    prompt: &str,
    session_id: Option<&str>,
    progress_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
  ) -> ProtocolOutcome<ProtocolReply> {
    let lock = account_turn_lock(&self.account_id);
    let _guard = lock.lock_owned().await;
    eprintln!(
      "[muse] send account={} cookie={} egress={}{} session={}",
      self.account_id,
      redact_secret(&self.cookie),
      self.egress_label,
      if self.is_direct() {
        "（直连，出口未配置）"
      } else {
        ""
      },
      session_id.unwrap_or("<default>")
    );
    legacy::send_and_stream_reply_in_session(
      &self.account_id,
      self.proxy_ref(),
      &self.cookie,
      session_id,
      prompt,
      &[],
      progress_tx,
      None,
      None,
    )
    .await
  }

  /// 上游会话列表（Muse 的 session = UI 上的「会话/分支」）。
  ///
  /// 和发送共用同一把账号锁：一条账号同时只开一条 Noise 连接（否则网关会把其中一条
  /// 踢掉，表现为「列表拉取失败 / 回复收不全」）。发送中不等待，直接告诉 UI 稍后再来。
  pub async fn sessions(&self) -> Result<Vec<super::threads::SessionInfo>, String> {
    let lock = account_turn_lock(&self.account_id);
    let guard = tokio::time::timeout(std::time::Duration::from_secs(3), lock.lock_owned())
      .await
      .map_err(|_| "账号正在这一轮对话里，等回复结束再刷新会话列表".to_string())?;
    let result =
      super::threads::fetch_sessions(&self.account_id, self.proxy_ref(), &self.cookie).await;
    drop(guard);
    match &result {
      Ok(rows) => eprintln!("[muse-threads] 上游会话 {} 条", rows.len()),
      Err(err) => eprintln!("[muse-threads] 拉取会话列表失败: {err}"),
    }
    result
  }

  /// 把回复里的媒体落到本机缓存（用同一条出口 + 同一份 cookie 去取）。
  pub async fn persist_media(
    &self,
    data_dir: &std::path::Path,
    media: &[GroupMediaAttachment],
  ) -> Vec<MediaItem> {
    if media.is_empty() {
      return Vec::new();
    }
    crate::media::persist(
      data_dir,
      &self.account_id,
      self.proxy_ref(),
      &self.cookie,
      media,
    )
    .await
  }

  /// 账号的 cookie/出口变化后，只清这个账号的缓存。
  pub fn invalidate(&self) {
    legacy::invalidate_account_caches(&self.account_id);
  }
}
