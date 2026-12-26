//! IPC 命令面：12 个命令（对照方案第四节第 5 条，命令越少契约越稳）。
//!
//! `account_list / add / remove / update / import_cookies / status_refresh /
//! chat_send / chat_history / chat_cancel / settings_get / settings_set / export`

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::core::registry::{QuotaState, StatusSnapshot};
use crate::muse::login::LoginManager;
use crate::store::{Account, Message, Settings, SettingsPatch};
use crate::AppState;

#[tauri::command]
pub fn account_list(state: State<'_, AppState>) -> Result<Vec<Account>, String> {
  state.registry.list()
}

/// `proxy_url` 可以为空（空 = 直连，需要「直连放行」，否则拒绝落库）。
#[tauri::command]
pub fn account_add(
  state: State<'_, AppState>,
  alias: String,
  cookie: String,
  proxy_url: Option<String>,
  store_uuid: Option<String>,
) -> Result<Account, String> {
  state.registry.add(
    &alias,
    &cookie,
    &proxy_url.unwrap_or_default(),
    store_uuid.as_deref(),
  )
}

/// 开一个独立 profile 的登录窗口，返回该账号的 uuid（= data store 标识）。
#[tauri::command]
pub fn login_start(
  app: AppHandle,
  login: State<'_, LoginManager>,
  alias: String,
) -> Result<String, String> {
  let alias = alias.trim();
  if alias.is_empty() {
    return Err("别名不能为空".to_string());
  }
  login.start(&app, alias)
}

/// 读该 profile 的 cookie：登录成功返回 Cookie 头，没登录返回 null。
#[tauri::command]
pub async fn login_check(
  app: AppHandle,
  login: State<'_, LoginManager>,
  uuid: String,
) -> Result<Option<String>, String> {
  login.check(&app, &uuid).await
}

/// 关掉登录窗口。`purge=false` 保留那份 data store —— 头像第三条路要靠它复用登录态；
/// `purge=true`（默认）连站点数据一起清掉。
#[tauri::command]
pub async fn login_cancel(
  app: AppHandle,
  login: State<'_, LoginManager>,
  uuid: String,
  purge: Option<bool>,
) -> Result<(), String> {
  if purge.unwrap_or(true) {
    login.cancel(&app, &uuid).await
  } else {
    login.close(&app, &uuid).await
  }
}

/// 拉这个账号的真实头像（a→b→c 三条路），落盘并写回 `avatar_path`。
///
/// 已经有本地文件且 `force=false` 时直接返回；三路都没有就返回 `path = None`
/// —— 前端据此什么都不画，绝不拿字母/方块顶替。
#[tauri::command]
pub async fn avatar_refresh(
  app: AppHandle,
  state: State<'_, AppState>,
  id: String,
  force: Option<bool>,
) -> Result<crate::muse::avatar::AvatarReport, String> {
  use crate::muse::avatar::{self, AvatarReport, ProbeInput};

  let account = state.registry.account(&id)?;
  if let Some(path) = &account.avatar_path {
    if !force.unwrap_or(false) {
      if let Some((kept, bytes)) = avatar::existing(path) {
        return Ok(AvatarReport {
          account_id: id.clone(),
          url: None,
          path: Some(kept),
          bytes,
          mime: None,
          source: Some("cache".to_string()),
          attempts: Vec::new(),
        });
      }
    }
  }
  let cookie = state
    .store
    .cookie(&id)?
    .ok_or_else(|| "账号没有 cookie".to_string())?;
  let proxy = match account.proxy_url.as_deref().map(str::trim) {
    Some(raw) if !raw.is_empty() => {
      Some(url::Url::parse(raw).map_err(|e| format!("出口地址无效：{e}"))?)
    }
    _ => None,
  };
  let report = avatar::probe(ProbeInput {
    app: &app,
    account_id: &id,
    cookie_header: &cookie,
    proxy_url: proxy.as_ref(),
    app_data: &state.data_dir,
    store_uuid: account.store_uuid.as_deref(),
  })
  .await;
  let stored = report.path.as_deref();
  if let Err(err) = state.store.set_avatar_path(&id, stored) {
    eprintln!("[avatar] 写回 avatar_path 失败: {err}");
  }
  eprintln!(
    "[avatar] account={id} result={} path={:?} bytes={} source={:?}",
    if report.path.is_some() { "hit" } else { "none" },
    report.path,
    report.bytes,
    report.source
  );
  Ok(report)
}

#[tauri::command]
pub fn account_remove(state: State<'_, AppState>, id: String) -> Result<(), String> {
  state.registry.remove(&id)
}

#[tauri::command]
pub fn account_update(
  state: State<'_, AppState>,
  id: String,
  alias: Option<String>,
  cookie: Option<String>,
  proxy_url: Option<String>,
) -> Result<Account, String> {
  state.registry.update(
    &id,
    alias.as_deref(),
    cookie.as_deref(),
    proxy_url.as_deref(),
  )
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
  pub imported: usize,
  pub skipped: usize,
}

/// CSV：每行 `别名,cookie,代理URL`。空行与注释（#）跳过。
#[tauri::command]
pub fn import_cookies(state: State<'_, AppState>, csv: String) -> Result<ImportReport, String> {
  let registry = &state.registry;
  let mut imported = 0usize;
  let mut skipped = 0usize;
  for (idx, raw) in csv.lines().enumerate() {
    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
      continue;
    }
    if idx == 0 && line.to_ascii_lowercase().starts_with("alias") {
      continue;
    }
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    if parts.len() < 3 {
      skipped += 1;
      continue;
    }
    match registry.add(parts[0], parts[1], parts[2], None) {
      Ok(_) => imported += 1,
      Err(err) => {
        eprintln!("[import] 第 {} 行跳过: {err}", idx + 1);
        skipped += 1;
      }
    }
  }
  Ok(ImportReport { imported, skipped })
}

#[tauri::command]
pub async fn status_refresh(
  state: State<'_, AppState>,
  id: String,
) -> Result<StatusSnapshot, String> {
  let registry = Arc::clone(&state.registry);
  registry.refresh_status(&id).await
}

/// 每个账号各自的额度态（内存表，按 account_id 一格）。
///
/// 侧栏每张账号卡只读自己那一格：拿不到就是 `percent: null`（UI 不画条）。
#[tauri::command]
pub fn quota_states(state: State<'_, AppState>) -> Vec<QuotaState> {
  state.registry.quota_states()
}

#[tauri::command]
pub fn chat_send(
  app: AppHandle,
  state: State<'_, AppState>,
  account_id: String,
  prompt: String,
  thread_id: Option<String>,
) -> Result<serde_json::Value, String> {
  let turn_id = state.chat.start(app, account_id, prompt, thread_id)?;
  Ok(serde_json::json!({ "turnId": turn_id }))
}

/// 读一个本地媒体文件给前端做 blob 播放。
///
/// WKWebView 走 asset 协议播大视频时拿不到时长、只出黑屏，所以视频/音频改走 IPC 取字节。
/// 只允许读 `data_dir/media` 下的文件，越界一律拒绝。
#[tauri::command]
pub fn media_bytes(
  state: State<'_, AppState>,
  path: String,
) -> Result<tauri::ipc::Response, String> {
  let root = state.data_dir.join("media");
  let target = std::path::PathBuf::from(&path);
  let root = root
    .canonicalize()
    .map_err(|e| format!("媒体目录不可用: {e}"))?;
  let real = target
    .canonicalize()
    .map_err(|e| format!("文件不存在: {e}"))?;
  if !real.starts_with(&root) {
    return Err("拒绝读取媒体目录之外的文件".to_string());
  }
  let meta = std::fs::metadata(&real).map_err(|e| format!("读不到文件信息: {e}"))?;
  if meta.len() > 512 * 1024 * 1024 {
    return Err("文件超过 512 MB，不在客户端内播放".to_string());
  }
  let bytes = std::fs::read(&real).map_err(|e| format!("读取失败: {e}"))?;
  Ok(tauri::ipc::Response::new(bytes))
}

/// 从上游补拉当前会话的历史（视频/图片成片是异步落库的，只能靠这个补回来）。
#[tauri::command]
pub async fn chat_sync(
  state: State<'_, AppState>,
  account_id: String,
  thread_id: Option<String>,
) -> Result<Vec<Message>, String> {
  let chat = state.chat.clone();
  chat.sync_thread(&account_id, thread_id.as_deref()).await
}

#[tauri::command]
pub fn chat_history(
  state: State<'_, AppState>,
  account_id: String,
  thread_id: Option<String>,
) -> Result<Vec<Message>, String> {
  state.chat.history(&account_id, thread_id.as_deref())
}

/// 重发一条失败的用户消息（只读/网络失败后点「未送达 · 重试」走这里）。
#[tauri::command]
pub fn chat_retry(
  app: AppHandle,
  state: State<'_, AppState>,
  message_id: String,
) -> Result<serde_json::Value, String> {
  let turn_id = state.chat.retry(app, &message_id)?;
  Ok(serde_json::json!({ "turnId": turn_id }))
}

#[tauri::command]
pub fn chat_cancel(state: State<'_, AppState>, turn_id: String) -> Result<(), String> {
  state.chat.cancel(&turn_id)
}

/// 暂停 / 启用账号（只影响本客户端：暂停后不发送、不自动刷状态）。
/// dev 调试通道：前端把一行字打到 stdout（WebKit 的 console 在 bundle 里看不到）。
/// release 构建里没有这个命令。
#[cfg(debug_assertions)]
#[tauri::command]
pub fn debug_note(text: String) {
  eprintln!("[fe] {text}");
}

#[tauri::command]
pub fn account_pause(
  state: State<'_, AppState>,
  id: String,
  paused: bool,
) -> Result<Account, String> {
  state.registry.set_paused(&id, paused)
}

/// 会话切换器的一行：本地 thread 与上游 session 合并后的视图。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadView {
  pub id: String,
  pub title: String,
  pub source: &'static str,
  pub message_count: i64,
  pub last_at: i64,
  pub snippet: String,
  pub is_primary: bool,
  pub is_thread: bool,
  pub pinned: bool,
  pub unread: i64,
  /// 上游 `view=archived` 那一页里的会话：默认仍然显示，但排到最后并降对比度。
  pub archived: bool,
  /// 上游 `can_send_messages`。false = 只读会话，前端不许进可输入态。
  pub can_send_messages: bool,
  /// 上游给的只读原因原文（实测 `peer`），有就原样显示。
  pub read_only_reason: Option<String>,
  /// 上游 `channel`（实测 `peer`）。
  pub channel: Option<String>,
  /// 对方 Muse 的 id（`muse1…`）：只读 peer 会话的「在主会话继续」靠它指路。
  pub peer_muse: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadListResult {
  pub threads: Vec<ThreadView>,
  /// 上游拉取失败时的原因（本地 thread 仍然返回，UI 只提示不阻塞）。
  pub upstream_error: Option<String>,
  /// 上游列表只拿到真子集（某页失败 / 撞上限）时为 true，UI 把条数显示成 `N+`。
  pub truncated: bool,
  /// truncated 的原因，直接给人看。
  pub note: Option<String>,
}

/// 会话列表：本地 thread（有历史才能切）+ 上游 session（Muse 里真实存在的会话）。
#[tauri::command]
pub async fn thread_list(
  state: State<'_, AppState>,
  account_id: String,
  force: Option<bool>,
) -> Result<ThreadListResult, String> {
  if force.unwrap_or(false) {
    // ⌘R / 同步会话：绕过 2 分钟缓存，真打一次上游。
    crate::muse::threads::invalidate_sessions_cache(&account_id);
  }
  let local = state.chat.threads(&account_id)?;
  let (upstream, upstream_error, truncated, note) =
    match state.registry.list_sessions(&account_id).await {
      Ok(page) => (page.sessions, None, page.truncated, page.note),
      Err(err) => (Vec::new(), Some(err), false, None),
    };

  let mut threads: Vec<ThreadView> = Vec::new();
  for row in &local {
    threads.push(ThreadView {
      id: row.thread_id.clone(),
      title: if row.thread_id == "default" {
        "默认会话".to_string()
      } else if let Some(hit) = upstream.iter().find(|s| s.id == row.thread_id) {
        session_title(hit)
      } else {
        row.preview.chars().take(24).collect()
      },
      source: "local",
      message_count: row.message_count,
      last_at: row.last_at,
      snippet: row.preview.clone(),
      is_primary: false,
      is_thread: false,
      pinned: false,
      unread: 0,
      archived: false,
      // 本地 thread 是我们自己的库，能写。
      can_send_messages: true,
      read_only_reason: None,
      channel: None,
      peer_muse: None,
    });
  }
  for session in &upstream {
    if local.iter().any(|row| row.thread_id == session.id) {
      // 本地已有历史：补上上游的元信息（主角是本地那条）。
      if let Some(hit) = threads.iter_mut().find(|t| t.id == session.id) {
        hit.source = "both";
        hit.title = session_title(session);
        hit.snippet = session.snippet.clone();
        hit.is_primary = session.is_primary;
        hit.is_thread = session.is_thread;
        hit.pinned = session.pinned;
        hit.unread = session.unread;
        hit.archived = session.archived;
        hit.can_send_messages = session.can_send_messages;
        hit.read_only_reason = session.read_only_reason.clone();
        hit.channel = session.channel.clone();
        hit.peer_muse = session.peer_muse.clone();
        hit.last_at = hit.last_at.max(session.updated_at.unwrap_or(0));
      }
      continue;
    }
    threads.push(ThreadView {
      id: session.id.clone(),
      title: session_title(session),
      source: "upstream",
      message_count: 0,
      last_at: session.updated_at.unwrap_or(0),
      snippet: session.snippet.clone(),
      is_primary: session.is_primary,
      is_thread: session.is_thread,
      pinned: session.pinned,
      unread: session.unread,
      archived: session.archived,
      can_send_messages: session.can_send_messages,
      read_only_reason: session.read_only_reason.clone(),
      channel: session.channel.clone(),
      peer_muse: session.peer_muse.clone(),
    });
  }
  // 置顶在前；归档整体沉到最后（用户要求「都要显示」，不是隐藏）；其余按最近活动。
  threads.sort_by(|a, b| {
    b.pinned
      .cmp(&a.pinned)
      .then(a.archived.cmp(&b.archived))
      .then(b.last_at.cmp(&a.last_at))
  });
  Ok(ThreadListResult {
    threads,
    upstream_error,
    truncated,
    note,
  })
}

fn session_title(session: &crate::muse::threads::SessionInfo) -> String {
  let title = session.title.trim();
  if !title.is_empty() {
    return title.chars().take(40).collect();
  }
  let snippet = session.snippet.trim();
  if !snippet.is_empty() {
    return snippet.chars().take(24).collect();
  }
  session.id.chars().take(8).collect()
}

#[tauri::command]
pub fn settings_get(state: State<'_, AppState>) -> Settings {
  state.store.settings()
}

#[tauri::command]
pub fn settings_set(state: State<'_, AppState>, patch: SettingsPatch) -> Result<Settings, String> {
  let next = state.store.set_settings(&patch)?;
  // 直连放行是进程级策略，改完立刻生效（下一次 resolve 就按新值走）。
  crate::net::egress::set_allow_direct(next.allow_direct);
  Ok(next)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
  pub path: String,
}
#[tauri::command]
pub fn export(app: AppHandle, state: State<'_, AppState>) -> Result<ExportResult, String> {
  let content = state.store.export_backup()?;
  let dir = app
    .path()
    .app_data_dir()
    .map_err(|e| format!("取应用数据目录失败: {e}"))?
    .join("exports");
  std::fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败: {e}"))?;
  let path = dir.join(format!(
    "muse-manager-backup-{}.json",
    crate::store::db::now_ms()
  ));
  std::fs::write(&path, content).map_err(|e| format!("写备份文件失败: {e}"))?;
  Ok(ExportResult {
    path: path.to_string_lossy().to_string(),
  })
}

// ---------------------------------------------------------------- 审批（approvals）

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalList {
  pub approvals: Vec<crate::muse::types::DirectApprovalRequest>,
  /// 拉取失败的原因：UI 只提示，不能当成「没有待办」。
  pub error: Option<String>,
}

/// 上游真实待审批列表（`GET /approvals`，Noise 一元通道）。
#[tauri::command]
pub async fn approval_list(
  state: State<'_, AppState>,
  account_id: String,
) -> Result<ApprovalList, String> {
  let session = state.registry.session(&account_id)?;
  match session.pending_approvals().await {
    Ok(approvals) => Ok(ApprovalList {
      approvals,
      error: None,
    }),
    Err(err) => Ok(ApprovalList {
      approvals: Vec::new(),
      error: Some(err),
    }),
  }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDecision {
  pub ok: bool,
  pub status: u64,
  pub message: String,
}

/// 回包：`POST /approvals/{id}/decide`（协议层已有的 decide_approval）。
#[tauri::command]
pub async fn approval_decide(
  state: State<'_, AppState>,
  account_id: String,
  approval_id: String,
  decision: String,
  message_revision: Option<i64>,
  always_scope: Option<String>,
) -> Result<ApprovalDecision, String> {
  let session = state.registry.session(&account_id)?;
  // 回包要重建 Noise 通道，偶尔会卡住；给个总时限，别让界面永远停在"回包中"。
  let res = tokio::time::timeout(
    std::time::Duration::from_secs(25),
    session.decide_approval(
      &approval_id,
      &decision,
      message_revision,
      always_scope.as_deref(),
    ),
  )
  .await
  .map_err(|_| "上游 25 秒没有回包，这次决定可能没送到；稍后重试".to_string())??;
  Ok(ApprovalDecision {
    ok: res.ok,
    status: res.status,
    message: res.message,
  })
}

// ---------------------------------------------------------------- 账号概览（会员卡 / 最近）

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityRow {
  pub at: i64,
  pub text: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountOverview {
  /// 本机落库的消息条数（额度拿不到时的兜底数据）。
  pub message_count: i64,
  /// 最近三条真实动静（跨会话）。
  pub activity: Vec<ActivityRow>,
}

fn head(text: &str, max: usize) -> String {
  let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
  if flat.chars().count() <= max {
    return flat;
  }
  format!("{}…", flat.chars().take(max).collect::<String>())
}

#[tauri::command]
pub fn account_overview(
  state: State<'_, AppState>,
  account_id: String,
) -> Result<AccountOverview, String> {
  let message_count = state.store.account_message_count(&account_id)?;
  let activity = state
    .store
    .recent_messages(&account_id, 3)?
    .into_iter()
    .map(|msg| {
      let text = if msg.role == "user" {
        format!("发送 · {}", head(&msg.content, 24))
      } else if let Some(media) = msg.media.as_ref().and_then(|rows| rows.first()) {
        let name = media.name.clone().unwrap_or_else(|| "未命名".to_string());
        match media.kind.as_str() {
          "image" => format!("收到图片 · {name}"),
          "video" => format!("收到视频 · {name}"),
          _ => format!("收到附件 · {name}"),
        }
      } else {
        format!("收到回复 · {}", head(&msg.content, 24))
      };
      ActivityRow {
        at: msg.created_at,
        text,
      }
    })
    .collect();
  Ok(AccountOverview {
    message_count,
    activity,
  })
}

// ---------------------------------------------------------------- 系统权限（真实 TCC）

#[tauri::command]
pub fn perm_status() -> crate::core::permissions::PermissionStatus {
  crate::core::permissions::status()
}

/// `kind` = `screen` | `accessibility`：真的申请一次，再深链到系统设置那一页。
#[tauri::command]
pub fn perm_request(kind: String) -> Result<(), String> {
  crate::core::permissions::request(&kind)
}

// ---------------------------------------------------------------- 出口自证（真实公网 IP）

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EgressIp {
  /// 探测成功时是真实公网 IP；失败是 None（UI 显示 `—`）。
  pub ip: Option<String>,
  /// 探测失败的原文，给 title 用。
  pub error: Option<String>,
}

/// 用**这个账号自己的出口**请求公网 IP 回显。直连也测（显示本机出口 IP）。
#[tauri::command]
pub async fn egress_ip(state: State<'_, AppState>, account_id: String) -> Result<EgressIp, String> {
  let account = state.registry.account(&account_id)?;
  let proxy = match account.proxy_url.as_deref().map(str::trim) {
    Some(raw) if !raw.is_empty() => {
      Some(url::Url::parse(raw).map_err(|e| format!("出口地址无效: {e}"))?)
    }
    _ => None,
  };
  match crate::muse::probe::egress_ip(proxy.as_ref()).await {
    Ok(ip) => Ok(EgressIp {
      ip: Some(ip),
      error: None,
    }),
    Err(err) => Ok(EgressIp {
      ip: None,
      error: Some(err),
    }),
  }
}

// ---------------------------------------------------------------- 额度取证（a/b 两步）

/// 把额度取证的每一步都摊开：哪条 URL、什么 HTTP、多少字节、命中哪些键。
/// 设置 sheet 在没有额度时直接展示 `reason`，不让用户只看到「拿不到」。
#[tauri::command]
pub async fn quota_diagnose(
  state: State<'_, AppState>,
  account_id: String,
) -> Result<crate::muse::quota::Report, String> {
  let session = state.registry.session(&account_id)?;
  Ok(crate::muse::quota::probe(&account_id, session.proxy_url(), session.cookie_ref()).await)
}
