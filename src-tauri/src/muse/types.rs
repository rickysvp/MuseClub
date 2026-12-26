//! 协议层与外壳之间的共享类型。
//!
//! 这里只放「数据形状」，不放行为：移植过来的协议代码依赖这些类型，
//! 但它们本身与传输方式无关，便于以后替换存储或 UI。

use serde::{Deserialize, Serialize};

/// 单 provider 的标识（本工程只服务 Muse，保留结构是为了不把 provider 概念写死进数据模型）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProviderId(String);

impl ProviderId {
  pub fn muse() -> Self {
    Self("muse".to_string())
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl std::fmt::Display for ProviderId {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str(&self.0)
  }
}

/// 附件描述（协议层与上层共用；字段名保持与上游事件一致）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMediaAttachment {
  pub kind: String,
  pub url: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub mime_type: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub name: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub local_path: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub text_preview: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub size_bytes: Option<u64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub sync_blob_sha256: Option<String>,
}

/// 额度明细（上游给的展示型字段，保持原始文案，不做二次加工）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QuotaDetail {
  #[serde(default)]
  pub plan_label: String,
  #[serde(default)]
  pub plan_value: String,
  #[serde(default)]
  pub plan_subtext: Option<String>,
  #[serde(default)]
  pub plan_used_percent: Option<u8>,
  #[serde(default)]
  pub extra_label: Option<String>,
  #[serde(default)]
  pub extra_value: Option<String>,
  #[serde(default)]
  pub extra_subtext: Option<String>,
  #[serde(default)]
  pub extra_used_percent: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectApprovalOption {
  pub label: String,
  pub decision: String,
  #[serde(default)]
  pub destructive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectApprovalRequest {
  pub provider: String,
  pub approval_id: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub conversation_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub dispatch_id: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub display_hint: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub message_revision: Option<i64>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub allow_always_scope: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub input_mode: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub input_placeholder: Option<String>,
  pub summary: String,
  #[serde(default)]
  pub options: Vec<DirectApprovalOption>,
}

/// 待上传附件（前端传入，含内联 base64 或本地路径）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectUploadAttachment {
  pub name: String,
  pub mime_type: String,
  #[serde(default)]
  pub data_base64: String,
  #[serde(default)]
  pub size: usize,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub local_path: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub extracted_text: Option<String>,
}

/// 协议层的三态返回：成功 / 需要重新登录 / 必须退回 WebView（逃生舱）。
///
/// `NeedsApproval` 的分支偏大，但它是冷路径（一轮对话最多命中几次），
/// boxing 换来的复杂度不值。
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum ProtocolOutcome<T> {
  Ok(T),
  NeedsAuth(String),
  NeedsApproval {
    partial_text: String,
    thread_url: Option<String>,
    approval: DirectApprovalRequest,
  },
  FallbackWebView(String),
}

impl<T> ProtocolOutcome<T> {
  pub fn is_ok(&self) -> bool {
    matches!(self, Self::Ok(_))
  }
}

#[derive(Debug, Clone)]
pub struct ProtocolReply {
  pub text: String,
  pub media: Vec<GroupMediaAttachment>,
  pub thread_url: Option<String>,
}

/// 提交检查点回调（上传/发送之间落盘用；Task 0 不接）。
pub type SubmissionCheckpoint<'a, Receipt> =
  &'a (dyn Fn(Receipt) -> futures_util::future::BoxFuture<'a, Result<(), String>> + Send + Sync);

/// 消息里内嵌的交互卡（上游 `payload.widgets[]`）。
///
/// 目前见到的是 `kind="option"`：Muse 把「要发就点一个」这种确认做成若干可选按钮，
/// 正文里只留一个 `[[hatch_widget:widget-…]]` 占位。客户端要把它渲染成可点的选项，
/// 不然用户看到的就是一串占位符、也点不了。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatWidget {
  pub id: String,
  pub kind: String,
  #[serde(default)]
  pub options: Vec<String>,
  /// 上游给的展示文案（`display_text`），选项为空时当标题用。
  #[serde(default)]
  pub text: String,
}
