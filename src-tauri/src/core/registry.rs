//! 账号注册表：CRUD + 状态刷新。
//!
//! 所有出口解析都走这里（`EgressAdapter`），所以「没有出口 → 不允许发送」
//! 是构造上就成立的，不依赖调用方记得检查。

use std::sync::Arc;

use crate::muse::session::AccountSession;
use crate::muse::types::ProtocolOutcome;
use crate::net::egress::{direct_allowed, EgressAccount, EgressAdapter, EgressError};
use crate::store::db::{now_ms, Account, Store};

pub struct Registry {
  store: Arc<Store>,
  adapter: Arc<dyn EgressAdapter>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusSnapshot {
  pub account_id: String,
  pub auth_state: String,
  pub quota_used: Option<i64>,
  pub quota_total: Option<i64>,
  pub detail: Option<String>,
}

impl Registry {
  pub fn new(store: Arc<Store>, adapter: Arc<dyn EgressAdapter>) -> Self {
    Self { store, adapter }
  }

  pub fn list(&self) -> Result<Vec<Account>, String> {
    self.store.list_accounts()
  }

  pub fn account(&self, id: &str) -> Result<Account, String> {
    self
      .store
      .get_account(id)?
      .ok_or_else(|| format!("账号 {id} 不存在"))
  }

  /// 新增账号。
  ///
  /// 出口可以为空：空 = 直连，但必须「直连已放行」（debug 默认、或设置页打开、
  /// 或 `MUSE_ALLOW_DIRECT=1`）。不放行就拒绝落库，避免建出一个必然发不出去的账号。
  pub fn add(&self, alias: &str, cookie: &str, proxy_url: &str) -> Result<Account, String> {
    let alias = alias.trim();
    if alias.is_empty() {
      return Err("别名不能为空".to_string());
    }
    if cookie.trim().is_empty() {
      return Err("Cookie 不能为空".to_string());
    }
    if proxy_url.trim().is_empty() && !direct_allowed() {
      return Err(
        "未配置出口代理，且直连未放行：请填代理 URL，或在设置里打开「允许直连（不推荐）」"
          .to_string(),
      );
    }
    self.ensure_egress(proxy_url)?;
    self
      .store
      .insert_account(alias, cookie.trim(), proxy_url.trim())
  }

  pub fn update(
    &self,
    id: &str,
    alias: Option<&str>,
    cookie: Option<&str>,
    proxy_url: Option<&str>,
  ) -> Result<Account, String> {
    if let Some(proxy) = proxy_url {
      self.ensure_egress(proxy)?;
    }
    let account = self.store.update_account(id, alias, cookie, proxy_url)?;
    // cookie/出口变了，只失效这一个账号的网关凭证。
    if cookie.is_some() || proxy_url.is_some() {
      crate::muse::legacy::invalidate_account_caches(id);
    }
    Ok(account)
  }

  pub fn remove(&self, id: &str) -> Result<(), String> {
    crate::muse::legacy::invalidate_account_caches(id);
    self.store.delete_account(id)
  }

  fn ensure_egress(&self, proxy_url: &str) -> Result<(), String> {
    let proxy = proxy_url.trim();
    let spec = self.adapter.resolve(&EgressAccount {
      account_id: "probe".to_string(),
      proxy_url: if proxy.is_empty() {
        None
      } else {
        Some(proxy.to_string())
      },
      session_tag: None,
    });
    spec.map(|_| ()).map_err(|err| match err {
      EgressError::NotConfigured => {
        "未配置出口代理，且直连未放行（fail-closed）：请填代理 URL，或打开「允许直连」".to_string()
      }
      other => other.to_string(),
    })
  }

  /// 构造一个可发送的会话。出口解析失败 = 该账号不可用（fail-closed）。
  pub fn session(&self, id: &str) -> Result<AccountSession, String> {
    let account = self.account(id)?;
    let cookie = self
      .store
      .cookie(id)?
      .ok_or_else(|| format!("账号 {id} 没有可用 cookie"))?;
    let spec = self
      .adapter
      .resolve(&EgressAccount {
        account_id: account.id.clone(),
        proxy_url: account.proxy_url.clone(),
        session_tag: None,
      })
      .map_err(|e| format!("{}（账号 {}）", e, account.alias))?;
    Ok(AccountSession::new(account.id, cookie, spec))
  }

  /// 刷新单个账号的登录态 + 额度，并把结果写回库里。
  pub async fn refresh_status(&self, id: &str) -> Result<StatusSnapshot, String> {
    let session = self.session(id)?;
    let snapshot = match session.status().await {
      ProtocolOutcome::Ok(status) => {
        let used = status.quota_percent.map(i64::from);
        let detail = status
          .quota_detail
          .as_ref()
          .map(|d| d.plan_value.clone())
          .filter(|s| !s.is_empty())
          .or(status.quota_text.clone());
        StatusSnapshot {
          account_id: session.account_id().to_string(),
          auth_state: "ok".to_string(),
          quota_used: used,
          quota_total: used.map(|_| 100),
          detail,
        }
      }
      ProtocolOutcome::NeedsAuth(msg) => StatusSnapshot {
        account_id: session.account_id().to_string(),
        auth_state: "expired".to_string(),
        quota_used: None,
        quota_total: None,
        detail: Some(msg),
      },
      ProtocolOutcome::FallbackWebView(msg) => StatusSnapshot {
        account_id: session.account_id().to_string(),
        auth_state: "unknown".to_string(),
        quota_used: None,
        quota_total: None,
        detail: Some(msg),
      },
      ProtocolOutcome::NeedsApproval { .. } => StatusSnapshot {
        account_id: session.account_id().to_string(),
        auth_state: "unknown".to_string(),
        quota_used: None,
        quota_total: None,
        detail: Some("状态查询返回了审批态，已忽略".to_string()),
      },
    };

    self.store.set_status(
      id,
      &snapshot.auth_state,
      snapshot.quota_used,
      snapshot.quota_total,
      None,
    )?;
    Ok(snapshot)
  }

  /// 哪些账号到了该刷新的时候（懒加载：只查过期的那几个）。
  pub fn due_for_refresh(&self, interval_minutes: u32) -> Result<Vec<String>, String> {
    let deadline = now_ms() - i64::from(interval_minutes) * 60_000;
    Ok(
      self
        .list()?
        .into_iter()
        .filter(|a| a.last_checked_at.is_none_or(|ts| ts < deadline))
        .map(|a| a.id)
        .collect(),
    )
  }
}
