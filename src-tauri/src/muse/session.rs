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
/// 审批专用的按账号锁：审批是独立的一条 Noise 连接，**不能**去抢「发送/刷新会话」
/// 那把 turn 锁，否则一开审批面板会把会话列表刷成「账号正在这一轮对话里」。
pub fn account_approval_lock(account_id: &str) -> Arc<AsyncMutex<()>> {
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

  /// 解密后的 cookie 头（额度取证 / 隐藏 WebView 注入要用）。
  pub fn cookie_ref(&self) -> &str {
    &self.cookie
  }

  /// 这个账号的出口（None = 直连）。
  pub fn proxy_url(&self) -> Option<&Url> {
    self.proxy.as_ref()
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
  pub async fn sessions(&self) -> Result<super::threads::SessionPage, String> {
    let lock = account_turn_lock(&self.account_id);
    let guard = tokio::time::timeout(std::time::Duration::from_secs(3), lock.lock_owned())
      .await
      .map_err(|_| "账号正在这一轮对话里，等回复结束再刷新会话列表".to_string())?;
    let result =
      super::threads::fetch_sessions(&self.account_id, self.proxy_ref(), &self.cookie).await;
    drop(guard);
    match &result {
      Ok(page) => eprintln!(
        "[muse-threads] 上游会话 {} 条（truncated={}）",
        page.sessions.len(),
        page.truncated
      ),
      Err(err) => eprintln!("[muse-threads] 拉取会话列表失败: {err}"),
    }
    result
  }

  /// 补拉一个上游会话的历史（含迟到的图片/视频成片）。
  ///
  /// 和发送共用账号锁：发送中不抢连接，直接返回「稍后再来」。
  pub async fn history(
    &self,
    session_id: &str,
    limit: usize,
  ) -> Result<Vec<super::legacy::HistoryMessage>, String> {
    let lock = account_turn_lock(&self.account_id);
    let guard = tokio::time::timeout(std::time::Duration::from_secs(3), lock.lock_owned())
      .await
      .map_err(|_| "账号正在这一轮对话里，等回复结束再同步历史".to_string())?;
    let proxy = self.proxy_ref();
    let client = super::http::build_protocol_http_client(proxy, 30)?;
    let result = super::legacy::fetch_history_messages(
      &client,
      &self.account_id,
      proxy,
      &self.cookie,
      session_id,
      limit,
    )
    .await;
    drop(guard);
    result
  }

  /// 上游当前的待审批列表（和发送共用账号锁：一条账号同时只开一条 Noise 连接）。
  pub async fn pending_approvals(
    &self,
  ) -> Result<Vec<super::types::DirectApprovalRequest>, String> {
    let lock = account_approval_lock(&self.account_id);
    let guard = tokio::time::timeout(std::time::Duration::from_secs(3), lock.lock_owned())
      .await
      .map_err(|_| "上一次审批还在进行，稍后重试".to_string())?;
    let result =
      super::approvals::fetch_pending(&self.account_id, self.proxy_ref(), &self.cookie).await;
    drop(guard);
    result
  }

  /// 后台轮询专用：通道被别人占着就立刻放弃，绝不排队等——
  /// 否则它会把用户点「允许」的那次回包饿在后面，卡片要等十几秒。
  pub async fn pending_approvals_nowait(
    &self,
  ) -> Result<Option<Vec<super::types::DirectApprovalRequest>>, String> {
    let lock = account_approval_lock(&self.account_id);
    let guard = match lock.try_lock_owned() {
      Ok(guard) => guard,
      Err(_) => return Ok(None),
    };
    let result =
      super::approvals::fetch_pending(&self.account_id, self.proxy_ref(), &self.cookie).await;
    drop(guard);
    result.map(Some)
  }

  /// 把审批决定回包给上游（真拜访 `/approvals/{id}/decide`）。
  pub async fn decide_approval(
    &self,
    approval_id: &str,
    decision: &str,
    message_revision: Option<i64>,
    always_scope: Option<&str>,
  ) -> Result<super::approvals::DecisionResult, String> {
    let lock = account_approval_lock(&self.account_id);
    // 用户点的是"允许"，比后台轮询优先：通道被占就等它让出来（最多 12s），
    // 不要三秒就回一句"稍后重试"——那会让人以为授权失败。
    let guard = {
      let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(12);
      loop {
        match lock.clone().try_lock_owned() {
          Ok(guard) => break guard,
          Err(_) if tokio::time::Instant::now() < deadline => {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
          }
          Err(_) => return Err("审批通道一直被占用，这次决定没发出去".to_string()),
        }
      }
    };
    let result = super::approvals::decide(
      &self.account_id,
      self.proxy_ref(),
      &self.cookie,
      approval_id,
      decision,
      message_revision,
      always_scope,
    )
    .await;
    drop(guard);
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
