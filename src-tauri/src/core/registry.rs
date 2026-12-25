//! 账号注册表：CRUD + 状态刷新。
//!
//! 所有出口解析都走这里（`EgressAdapter`），所以「没有出口 → 不允许发送」
//! 是构造上就成立的，不依赖调用方记得检查。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::Semaphore;

use crate::muse::session::AccountSession;
use crate::muse::types::ProtocolOutcome;
use crate::net::egress::{direct_allowed, EgressAccount, EgressAdapter, EgressError};
use crate::store::db::{now_ms, Account, Store};

pub struct Registry {
  store: Arc<Store>,
  adapter: Arc<dyn EgressAdapter>,
  /// 额度是**按账号**的一份真实状态：`account_id → QuotaState`。
  ///
  /// 换账号只是换读哪一格，绝不用「最后探测到的那个账号」的值去渲染所有行。
  quota: Mutex<HashMap<String, QuotaState>>,
  /// 探测闸门：全局并发 1，多账号先后排，避免同一出口同时打上游被 409。
  quota_gate: Arc<Semaphore>,
}

/// 一个账号的额度真值快照（内存态；`source` 说明是哪条路给的）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaState {
  pub account_id: String,
  /// 上游「已用百分比」；拿不到就是 None（UI 不画条、不编数）。
  pub percent: Option<i64>,
  /// 重置文案（上游 `statusSubtitle`，例如「周限额重置时间：12月29日」）。
  pub resets_at: Option<String>,
  /// 套餐名（上游 `tier.name`）。
  pub tier: Option<String>,
  /// `quota_states` 里的出处：`status` / `probe` / `db`（重启后从库里捞回的那份）。
  pub source: Option<String>,
  /// 拿不到时的原因 / 命中字段说明。
  pub note: Option<String>,
  pub auth_state: String,
  pub updated_at: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusSnapshot {
  pub account_id: String,
  pub auth_state: String,
  pub quota_used: Option<i64>,
  pub quota_total: Option<i64>,
  /// 上游原文的额度文案（`plan_value` → `quota_text`，取第一个非空的）。
  ///
  /// UI 直接显示这段原文；拿不到就是 None，**不做百分比换算、不编数字**。
  pub quota_text: Option<String>,
  /// 上游给的「已用百分比」（真值，可能为 None）。
  pub quota_percent: Option<i64>,
  /// 额度出处 / 拿不到的具体原因（设置 sheet 要原样写出来）。
  pub quota_note: Option<String>,
  /// 套餐名（上游 `tier.name` / `usageRowLabel`）。
  pub quota_plan: Option<String>,
  /// 重置文案（上游 `statusSubtitle`，例如「周限额重置时间：12月29日」）。
  pub quota_reset: Option<String>,
  /// 额外额度（上游 `topupRowLabel` + `topupRowValueLabel`）。
  pub quota_extra: Option<String>,
  pub detail: Option<String>,
}

impl Registry {
  pub fn new(store: Arc<Store>, adapter: Arc<dyn EgressAdapter>) -> Self {
    Self {
      store,
      adapter,
      quota: Mutex::new(HashMap::new()),
      quota_gate: Arc::new(Semaphore::new(1)),
    }
  }

  /// 读某个账号的额度态（没有就是 None，不拿别的账号顶替）。
  pub fn quota_state(&self, id: &str) -> Option<QuotaState> {
    self.quota.lock().ok().and_then(|m| m.get(id).cloned())
  }

  /// 全部账号的额度态；内存里没有的账号用库里上次落的值补一格（`source = "db"`）。
  pub fn quota_states(&self) -> Vec<QuotaState> {
    let accounts = self.store.list_accounts().unwrap_or_default();
    let guard = self.quota.lock().ok();
    let mut out = Vec::with_capacity(accounts.len());
    for account in accounts {
      let cached = guard.as_ref().and_then(|m| m.get(&account.id).cloned());
      out.push(cached.unwrap_or_else(|| {
        QuotaState {
          account_id: account.id.clone(),
          percent: account.quota_used,
          resets_at: None,
          tier: None,
          source: account.quota_used.map(|_| "db".to_string()),
          note: account
            .quota_used
            .map(|_| "上次会话落库的额度，尚未重新探测".to_string()),
          auth_state: account.auth_state.clone(),
          updated_at: account.last_checked_at.unwrap_or(0),
        }
      }));
    }
    out
  }

  fn put_quota(&self, snapshot: &StatusSnapshot, source: &str) {
    let state = QuotaState {
      account_id: snapshot.account_id.clone(),
      percent: snapshot.quota_percent,
      resets_at: snapshot.quota_reset.clone(),
      tier: snapshot.quota_plan.clone(),
      source: Some(source.to_string()),
      note: snapshot.quota_note.clone(),
      auth_state: snapshot.auth_state.clone(),
      updated_at: now_ms(),
    };
    if let Ok(mut map) = self.quota.lock() {
      map.insert(state.account_id.clone(), state);
    }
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
  pub fn add(
    &self,
    alias: &str,
    cookie: &str,
    proxy_url: &str,
    store_uuid: Option<&str>,
  ) -> Result<Account, String> {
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
      .insert_account(alias, cookie.trim(), proxy_url.trim(), store_uuid)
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
    let before = self.account(id).ok().and_then(|a| a.proxy_url);
    let account = self.store.update_account(id, alias, cookie, proxy_url)?;
    // cookie/出口变了，只失效这一个账号的网关凭证（凭证是按 account_id 缓存的）。
    if cookie.is_some() || proxy_url.is_some() {
      crate::muse::legacy::invalidate_account_caches(id);
      crate::muse::threads::invalidate_sessions_cache(id);
    }
    // 出口换了：把旧出口的连接池丢掉。旧隧道可能已经被节点剔除，
    // 复用它会表现为「改了代理却还是连不上」。直连（None）不进池子，不用清。
    if proxy_url.is_some() {
      let after = account.proxy_url.as_deref();
      if before.as_deref() != after {
        if let Some(old) = before.as_deref().and_then(|raw| url::Url::parse(raw).ok()) {
          crate::muse::http::evict_protocol_http_client(Some(&old));
        }
      }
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
    if account.paused {
      return Err(format!("账号「{}」已暂停，先点启用再发送", account.alias));
    }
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
  ///
  /// 全局并发 1（`quota_gate`）：多账号启动时排队探测，不会同时打上游。
  pub async fn refresh_status(&self, id: &str) -> Result<StatusSnapshot, String> {
    let _permit = self
      .quota_gate
      .acquire()
      .await
      .map_err(|e| format!("额度探测闸门已关闭: {e}"))?;
    let session = self.session(id)?;
    let snapshot = match session.status().await {
      ProtocolOutcome::Ok(status) => {
        // 上游给什么就显示什么：优先 plan_value（例如 "12 / 50"），否则 quota_text。
        let quota_text = status
          .quota_detail
          .as_ref()
          .map(|d| d.plan_value.trim().to_string())
          .filter(|s| !s.is_empty())
          .or_else(|| status.quota_text.clone())
          .filter(|s| !s.trim().is_empty());
        // 上游给的是「剩余百分比」，UI 要显示「已用」：优先用 detail 里上游自己算好的
        // `plan_used_percent`，没有再按 100 - 剩余 兜底，绝不编数字。
        let used = status
          .quota_detail
          .as_ref()
          .and_then(|d| d.plan_used_percent)
          .map(i64::from)
          .or_else(|| status.quota_percent.map(|p| 100 - i64::from(p)))
          .map(|p| p.clamp(0, 100));
        let detail = status
          .quota_detail
          .as_ref()
          .and_then(|d| d.plan_subtext.clone().filter(|s| !s.is_empty()))
          .or(status.quota_text.clone());
        let mut snapshot = StatusSnapshot {
          account_id: session.account_id().to_string(),
          auth_state: "ok".to_string(),
          quota_used: used,
          quota_total: used.map(|_| 100),
          quota_text,
          quota_percent: used,
          quota_note: None,
          quota_plan: status
            .quota_detail
            .as_ref()
            .map(|d| d.plan_label.trim().to_string())
            .filter(|s| !s.is_empty()),
          quota_reset: status
            .quota_detail
            .as_ref()
            .and_then(|d| d.plan_subtext.clone())
            .filter(|s| !s.trim().is_empty()),
          quota_extra: status.quota_detail.as_ref().and_then(|d| {
            match (&d.extra_label, &d.extra_value) {
              (Some(label), Some(value)) => Some(format!("{label} · {value}")),
              (None, Some(value)) => Some(value.clone()),
              (Some(label), None) => Some(label.clone()),
              _ => None,
            }
          }),
          detail,
        };
        if snapshot.quota_text.is_none() && snapshot.quota_percent.is_none() {
          // 快路径（订阅 server action）没给额度：再按「页面 RSC → 动态 action id」
          // 走一遍取证，能拿到就用真值，拿不到把每步 HTTP/字段原因带回去。
          let report =
            crate::muse::quota::probe(id, session.proxy_url(), session.cookie_ref()).await;
          if let Some(hit) = &report.hit {
            let used = report
              .detail
              .as_ref()
              .and_then(|d| d.plan_used_percent)
              .map(i64::from)
              .or_else(|| hit.percent.map(|p| 100 - i64::from(p)))
              .map(|p| p.clamp(0, 100));
            snapshot.quota_text = hit.text.clone();
            snapshot.quota_percent = used;
            snapshot.quota_used = used;
            snapshot.quota_total = used.map(|_| 100);
            snapshot.quota_plan = report
              .detail
              .as_ref()
              .map(|d| d.plan_label.trim().to_string())
              .filter(|s| !s.is_empty());
            snapshot.quota_reset = report
              .detail
              .as_ref()
              .and_then(|d| d.plan_subtext.clone())
              .filter(|s| !s.trim().is_empty());
            snapshot.quota_extra =
              report
                .detail
                .as_ref()
                .and_then(|d| match (&d.extra_label, &d.extra_value) {
                  (Some(label), Some(value)) => Some(format!("{label} · {value}")),
                  (None, Some(value)) => Some(value.clone()),
                  (Some(label), None) => Some(label.clone()),
                  _ => None,
                });
            snapshot.quota_note = Some(format!(
              "{} · 字段 subscription.usage.percentUsed、subscription.topupBalance",
              hit.source
            ));
            eprintln!(
              "[muse-quota] 命中 {} → text={:?} percent={:?}",
              hit.source, hit.text, hit.percent
            );
          } else {
            snapshot.quota_note = Some(report.reason());
          }
        } else {
          snapshot.quota_note = Some("来源 POST / 订阅 server action".to_string());
        }
        snapshot
      }
      ProtocolOutcome::NeedsAuth(msg) => StatusSnapshot {
        account_id: session.account_id().to_string(),
        auth_state: "expired".to_string(),
        quota_used: None,
        quota_total: None,
        quota_text: None,
        quota_percent: None,
        quota_note: None,
        quota_plan: None,
        quota_reset: None,
        quota_extra: None,
        detail: Some(msg),
      },
      ProtocolOutcome::FallbackWebView(msg) => StatusSnapshot {
        account_id: session.account_id().to_string(),
        auth_state: "unknown".to_string(),
        quota_used: None,
        quota_total: None,
        quota_text: None,
        quota_percent: None,
        quota_note: None,
        quota_plan: None,
        quota_reset: None,
        quota_extra: None,
        detail: Some(msg),
      },
      ProtocolOutcome::NeedsApproval { .. } => StatusSnapshot {
        account_id: session.account_id().to_string(),
        auth_state: "unknown".to_string(),
        quota_used: None,
        quota_total: None,
        quota_text: None,
        quota_percent: None,
        quota_note: None,
        quota_plan: None,
        quota_reset: None,
        quota_extra: None,
        detail: Some("状态查询返回了审批态，已忽略".to_string()),
      },
    };

    // 库里只记登录态与检查时间：额度原文每次刷新实时回给 UI，
    // 不把「百分比 / 100」这种换算结果落库（那等于自己编数）。
    self
      .store
      .set_status(id, &snapshot.auth_state, None, None, None)?;
    // 内存里按账号存一格：多账号各有各的百分比，切账号只是换读哪一格。
    let source = if snapshot.quota_percent.is_some() {
      "status"
    } else {
      "none"
    };
    self.put_quota(&snapshot, source);
    Ok(snapshot)
  }

  /// 暂停 / 启用（暂停只影响本客户端的发送与自动刷新，不动上游账号）。
  pub fn set_paused(&self, id: &str, paused: bool) -> Result<Account, String> {
    self.store.set_paused(id, paused)
  }

  /// 上游会话列表。
  pub async fn list_sessions(&self, id: &str) -> Result<crate::muse::threads::SessionPage, String> {
    self.session(id)?.sessions().await
  }

  /// 哪些账号到了该刷新的时候（懒加载：只查过期的那几个）。
  pub fn due_for_refresh(&self, interval_minutes: u32) -> Result<Vec<String>, String> {
    let deadline = now_ms() - i64::from(interval_minutes) * 60_000;
    Ok(
      self
        .list()?
        .into_iter()
        .filter(|a| !a.paused)
        .filter(|a| a.last_checked_at.is_none_or(|ts| ts < deadline))
        .map(|a| a.id)
        .collect(),
    )
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::net::egress::DirectUrlAdapter;

  fn registry() -> (Arc<Store>, Registry) {
    let store = Arc::new(Store::open_in_memory().expect("store"));
    let registry = Registry::new(Arc::clone(&store), Arc::new(DirectUrlAdapter));
    (store, registry)
  }

  fn snapshot(id: &str, percent: Option<i64>) -> StatusSnapshot {
    StatusSnapshot {
      account_id: id.to_string(),
      auth_state: "ok".to_string(),
      quota_used: percent,
      quota_total: percent.map(|_| 100),
      quota_text: None,
      quota_percent: percent,
      quota_note: None,
      quota_plan: Some("免费版".to_string()),
      quota_reset: Some("周限额重置时间：12月29日".to_string()),
      quota_extra: None,
      detail: None,
    }
  }

  #[test]
  fn quota_is_per_account_not_last_probe() {
    let (store, registry) = registry();
    let a = store.insert_account("A", "cookie=a", "", None).expect("a");
    let b = store.insert_account("B", "cookie=b", "", None).expect("b");

    // A 探到 5%，B 探到 63%：各自一格，互不覆盖。
    registry.put_quota(&snapshot(&a.id, Some(5)), "status");
    registry.put_quota(&snapshot(&b.id, Some(63)), "status");

    assert_eq!(registry.quota_state(&a.id).unwrap().percent, Some(5));
    assert_eq!(registry.quota_state(&b.id).unwrap().percent, Some(63));

    let states = registry.quota_states();
    let pick = |id: &str| states.iter().find(|s| s.account_id == id).unwrap().percent;
    assert_eq!(pick(&a.id), Some(5));
    assert_eq!(pick(&b.id), Some(63));
  }

  #[test]
  fn quota_state_is_none_without_probe() {
    let (store, registry) = registry();
    let a = store.insert_account("A", "cookie=a", "", None).expect("a");
    assert!(registry.quota_state(&a.id).is_none());
    // 没探过 = percent null，UI 不画条；不是拿 0 顶替。
    assert_eq!(registry.quota_states()[0].percent, None);
  }

  #[test]
  fn update_rewrites_alias_and_cookie() {
    let (store, registry) = registry();
    let account = store
      .insert_account("旧别名", "cookie=old", "socks5h://127.0.0.1:1080", None)
      .expect("insert");
    let updated = registry
      .update(&account.id, Some("新别名"), Some("cookie=new"), None)
      .expect("update");
    assert_eq!(updated.alias, "新别名");
    assert_eq!(
      store.cookie(&account.id).unwrap().as_deref(),
      Some("cookie=new")
    );
    // 没传的字段不动：出口还在。
    assert_eq!(
      updated.proxy_url.as_deref(),
      Some("socks5h://127.0.0.1:1080")
    );
  }

  #[test]
  fn update_with_empty_proxy_clears_egress_to_direct() {
    let (store, registry) = registry();
    let account = store
      .insert_account("a", "cookie=x", "socks5h://127.0.0.1:1080", None)
      .expect("insert");
    // 设置页里的「直连已放行」在 debug 构建里默认开；测试里显式打开，避免依赖构建模式。
    crate::net::egress::set_allow_direct(true);
    let updated = registry
      .update(&account.id, None, None, Some(""))
      .expect("清出口");
    assert_eq!(updated.proxy_url, None);
    // 清成直连之后 session 仍能构造出来（直连已放行），cookie 也还在。
    assert!(registry.session(&account.id).is_ok());
  }

  #[test]
  fn paused_account_refuses_session_and_skips_auto_refresh() {
    let (store, registry) = registry();
    let account = store
      .insert_account("p", "cookie=y", "socks5h://127.0.0.1:1080", None)
      .expect("insert");
    registry.set_paused(&account.id, true).expect("pause");
    let err = registry.session(&account.id).err().expect("应拒绝");
    assert!(err.contains("已暂停"), "实际: {err}");
    assert!(!registry.due_for_refresh(1).unwrap().contains(&account.id));
    registry.set_paused(&account.id, false).expect("resume");
    assert!(registry.session(&account.id).is_ok());
  }
}
