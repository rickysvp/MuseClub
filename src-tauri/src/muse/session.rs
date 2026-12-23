//! 账号会话：把「一个账号 = 一条出口 + 一份 cookie + 一把串行锁」落成一个对象。
//!
//! 上层（commands / scheduler）只碰这里，不直接碰移植过来的协议函数，
//! 这样 Task 1 裁剪协议层时，改动不会外溢到 UI。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::Mutex as AsyncMutex;
use url::Url;

use super::legacy::{self, MuseAccountStatus};
use super::types::{ProtocolOutcome, ProtocolReply};
use crate::net::egress::EgressSpec;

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
  pub async fn send(
    &self,
    prompt: &str,
    progress_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
  ) -> ProtocolOutcome<ProtocolReply> {
    let lock = account_turn_lock(&self.account_id);
    let _guard = lock.lock_owned().await;
    eprintln!(
      "[muse] send account={} cookie={} egress={}{}",
      self.account_id,
      redact_secret(&self.cookie),
      self.egress_label,
      if self.is_direct() {
        "（直连，出口未配置）"
      } else {
        ""
      }
    );
    legacy::send_and_stream_reply(
      &self.account_id,
      self.proxy_ref(),
      &self.cookie,
      prompt,
      &[],
      progress_tx,
    )
    .await
  }

  /// 账号的 cookie/出口变化后，只清这个账号的缓存。
  pub fn invalidate(&self) {
    legacy::invalidate_account_caches(&self.account_id);
  }
}
