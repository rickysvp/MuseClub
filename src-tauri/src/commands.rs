//! IPC 命令面：12 个命令（对照方案第四节第 5 条，命令越少契约越稳）。
//!
//! `account_list / add / remove / update / import_cookies / status_refresh /
//! chat_send / chat_history / chat_cancel / settings_get / settings_set / export`

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::core::registry::StatusSnapshot;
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
) -> Result<Account, String> {
  state
    .registry
    .add(&alias, &cookie, &proxy_url.unwrap_or_default())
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

/// 关掉登录窗口并清理这个 profile。
#[tauri::command]
pub async fn login_cancel(
  app: AppHandle,
  login: State<'_, LoginManager>,
  uuid: String,
) -> Result<(), String> {
  login.cancel(&app, &uuid).await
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
    match registry.add(parts[0], parts[1], parts[2]) {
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

#[tauri::command]
pub fn chat_history(
  state: State<'_, AppState>,
  account_id: String,
  thread_id: Option<String>,
) -> Result<Vec<Message>, String> {
  state.chat.history(&account_id, thread_id.as_deref())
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
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadListResult {
  pub threads: Vec<ThreadView>,
  /// 上游拉取失败时的原因（本地 thread 仍然返回，UI 只提示不阻塞）。
  pub upstream_error: Option<String>,
}

/// 会话列表：本地 thread（有历史才能切）+ 上游 session（Muse 里真实存在的会话）。
#[tauri::command]
pub async fn thread_list(
  state: State<'_, AppState>,
  account_id: String,
) -> Result<ThreadListResult, String> {
  let local = state.chat.threads(&account_id)?;
  let (upstream, upstream_error) = match state.registry.list_sessions(&account_id).await {
    Ok(rows) => (rows, None),
    Err(err) => (Vec::new(), Some(err)),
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
    });
  }
  threads.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.last_at.cmp(&a.last_at)));
  Ok(ThreadListResult {
    threads,
    upstream_error,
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
