//! 上游审批（approvals）。
//!
//! 两件事，都是真拜访上游、不猜字段：
//! - `GET /approvals`（Noise 一元通道，SERVICE_SENTINEL）拿「待处理」列表；
//! - `POST /approvals/{id}/decide` 回包（协议层已有的 `decide_approval`）。
//!
//! 事件流里的 `approvals.snapshot` 之类只是「有变化」的信号，真正的待办以这里为准
//! （见 `legacy::poke_approvals`）。

use std::time::Duration;

use url::Url;

use super::http::build_protocol_http_client;
use super::legacy::{self, MuseNoiseConn};
use super::types::{DirectApprovalRequest, ProtocolOutcome};

/// 一次决定的回执（上游 HTTP 状态 + 原始响应，原样回给 UI 便于排查）。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionResult {
  /// 上游接受了这次决定（2xx，或 404/409/410 = 这条审批已经不在待办了）。
  pub ok: bool,
  pub status: u64,
  pub message: String,
}

async fn connect(
  account_uuid: &str,
  proxy_url: Option<&Url>,
  cookie_header: &str,
) -> Result<MuseNoiseConn, String> {
  if cookie_header.trim().is_empty() {
    return Err("账号没有 cookie".to_string());
  }
  let client = build_protocol_http_client(proxy_url, 20)?;
  match legacy::connect_muse_noise(&client, account_uuid, proxy_url, cookie_header).await {
    ProtocolOutcome::Ok(conn) => Ok(conn),
    ProtocolOutcome::NeedsAuth(msg) => Err(msg),
    ProtocolOutcome::FallbackWebView(msg) => Err(msg),
    ProtocolOutcome::NeedsApproval { .. } => Err("连网关时返回了审批态".to_string()),
  }
}

/// 上游当前的待审批列表（空数组 = 真的没有待办）。
pub async fn fetch_pending(
  account_uuid: &str,
  proxy_url: Option<&Url>,
  cookie_header: &str,
) -> Result<Vec<DirectApprovalRequest>, String> {
  let mut conn = connect(account_uuid, proxy_url, cookie_header).await?;
  let rows = conn.fetch_all_pending_approvals().await;
  Ok(rows)
}

/// 把用户的选择回包给上游。
pub async fn decide(
  account_uuid: &str,
  proxy_url: Option<&Url>,
  cookie_header: &str,
  approval_id: &str,
  decision: &str,
  message_revision: Option<i64>,
  always_scope: Option<&str>,
) -> Result<DecisionResult, String> {
  let started = std::time::Instant::now();
  let mut conn = connect(account_uuid, proxy_url, cookie_header).await?;
  let (status, body) = conn
    .decide_approval(
      approval_id,
      decision,
      message_revision,
      always_scope,
      Duration::from_secs(15),
    )
    .await?;
  let ok = (200..300).contains(&status) || matches!(status, 404 | 409 | 410);
  eprintln!(
    "[muse-approval] decide aid={} decision={} HTTP {} ok={} 用时 {}ms",
    approval_id,
    decision,
    status,
    ok,
    started.elapsed().as_millis()
  );
  Ok(DecisionResult {
    ok,
    status,
    message: body.to_string(),
  })
}
