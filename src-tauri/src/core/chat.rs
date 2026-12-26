//! 发送编排：一条消息 = 一个 turn，可取消，流式回调。
//!
//! 取消的实现是 abort 掉 turn 的任务（协议层没有「半路取消」的帧），
//! 所以要保证 abort 之后状态是干净的：消息落库和事件都只在这一个任务里做。
//!
//! 投递状态（v9）：用户消息**先落 `pending`**，上游接受后才改 `sent`；
//! 被上游拒（典型是只读会话的 HTTP 409 read_only_session）就改 `failed`，
//! 界面在气泡下挂「未送达 · 重试」，重试把同一条消息原样再发一次。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::Semaphore;

use crate::core::registry::Registry;
use crate::muse::types::ProtocolOutcome;
use crate::store::db::MediaItem;
use crate::store::Message as StoredMessage;
use crate::store::Store;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatDelta {
  pub turn_id: String,
  pub account_id: String,
  pub delta: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatDone {
  pub turn_id: String,
  pub account_id: String,
  /// 这一轮用户消息在本地的 id：前端据此把那条气泡从 pending 翻成 sent/failed。
  pub message_id: String,
  pub text: String,
  /// 这一轮回复带的媒体（已经落盘，`path` 可以直接给 `convertFileSrc`）。
  pub media: Vec<MediaItem>,
  pub error: Option<String>,
  /// 错误的机器可读分类（`read_only_session` / `auth` / 上游 error.code），
  /// 前端按它决定提示口径；`error` 已经是人话，不含 JSON。
  pub error_kind: Option<String>,
}

/// 上游要求权限审批时推给前端的事件（前端据此弹审批 sheet）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalNeeded {
  pub account_id: String,
  pub thread_id: String,
  /// 审批发生前已经流出来的那半段回复（同时也会落库，不会丢）。
  pub partial_text: String,
  pub approval: crate::muse::types::DirectApprovalRequest,
}

/// `default` 与本地新建的 `local-…` 都不带 session_id 发给上游。
fn upstream_session_id(thread: &str) -> Option<String> {
  let t = thread.trim();
  if t.is_empty() || t == "default" || t.starts_with("local-") {
    None
  } else {
    Some(t.to_string())
  }
}

/// 上游错误里常把 JSON 原样塞在冒号后面（`… HTTP 409: {"error":{…}}`）。
/// 界面上不能给用户看这段 JSON，所以在这里拆成「人话 + 错误码」。
/// 只读会话的 409 单独归到 `read_only_session`，前端据此走只读提示。
fn humanize_error(raw: &str) -> (String, Option<String>) {
  let mut head = raw.trim().to_string();
  let mut code: Option<String> = None;
  for sep in [": {", "：{"] {
    if let Some(idx) = raw.find(sep) {
      if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw[idx + sep.len() - 1..]) {
        code = value
          .pointer("/error/code")
          .and_then(|c| c.as_str())
          .map(str::to_string);
      }
      head = raw[..idx].trim().to_string();
      break;
    }
  }
  let is_read_only = code.as_deref() == Some("read_only_session")
    || raw.contains("read_only_session")
    || (raw.contains("HTTP 409") && raw.to_lowercase().contains("view-only"));
  if is_read_only {
    return (
      "此会话只读：上游拒绝写入（read_only_session）".to_string(),
      Some("read_only_session".to_string()),
    );
  }
  match &code {
    Some(code) => (format!("{head}（{code}）"), Some(code.clone())),
    None => (head, None),
  }
}

/// 那行错误字别太长：只留前 240 个字符。
fn clip(text: String) -> String {
  if text.chars().count() > 240 {
    text.chars().take(240).collect::<String>() + "…"
  } else {
    text
  }
}

/// 一条在跑的 turn：任务句柄 + 它对应的用户消息 id（取消时要收尾状态）。
type TurnEntry = (tauri::async_runtime::JoinHandle<()>, String);
type TurnMap = Arc<Mutex<HashMap<String, TurnEntry>>>;

pub struct ChatService {
  store: Arc<Store>,
  registry: Arc<Registry>,
  /// turn_id -> (任务句柄, 那条用户消息的 id)：取消时要把消息状态收尾。
  turns: TurnMap,
  gate: Arc<Semaphore>,
  /// 媒体缓存的根（`<data_dir>/media/…`）。
  data_dir: std::path::PathBuf,
}

impl ChatService {
  pub fn new(store: Arc<Store>, registry: Arc<Registry>, data_dir: std::path::PathBuf) -> Self {
    let concurrency = store.settings().global_concurrency.max(1) as usize;
    Self {
      store,
      registry,
      turns: Arc::new(Mutex::new(HashMap::new())),
      gate: Arc::new(Semaphore::new(concurrency)),
      data_dir,
    }
  }

  pub fn history(
    &self,
    account_id: &str,
    thread_id: Option<&str>,
  ) -> Result<Vec<StoredMessage>, String> {
    let thread = thread_id
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .unwrap_or("default");
    self.store.list_messages(account_id, thread, 400)
  }

  /// 从上游补拉一个会话的历史，把本地没有的消息（尤其是视频/图片成片）落库。
  ///
  /// 返回同步后的完整消息列表；本地发送过的消息不受影响（id 前缀 `up:` 区分）。
  pub async fn sync_thread(
    &self,
    account_id: &str,
    thread_id: Option<&str>,
  ) -> Result<Vec<StoredMessage>, String> {
    let thread = thread_id
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .unwrap_or("default")
      .to_string();
    let Some(sid) = upstream_session_id(&thread) else {
      // 本地会话（上游还没有）没有历史可补。
      return self.history(account_id, Some(&thread));
    };
    let session = self.registry.session(account_id)?;
    let started = std::time::Instant::now();
    let msgs = session.history(&sid, 40).await?;
    // 本地刚发出去的消息也会进上游历史，别在库里出现两条一模一样的。
    let local: Vec<(String, String)> = self
      .history(account_id, Some(&thread))
      .unwrap_or_default()
      .into_iter()
      .filter(|m| !m.id.starts_with("up:"))
      .map(|m| (m.role.clone(), m.content.trim().to_string()))
      .collect();
    let mut added = 0usize;
    let mut media_count = 0usize;
    for m in &msgs {
      let media = if m.media.is_empty() {
        Vec::new()
      } else {
        session.persist_media(&self.data_dir, &m.media).await
      };
      media_count += media.iter().filter(|i| i.path.is_some()).count();
      if m.text.trim().is_empty() && media.iter().all(|i| i.path.is_none()) {
        continue;
      }
      let id = format!("up:{}", m.id);
      if m.created_at_ms <= 0 {
        continue;
      }
      if local
        .iter()
        .any(|(role, text)| role == &m.role && text == m.text.trim())
      {
        continue;
      }
      if let Err(err) = self.store.upsert_upstream_message(
        &id,
        account_id,
        &thread,
        &m.role,
        &m.text,
        Some(&media),
        Some(&m.widgets),
        m.created_at_ms,
      ) {
        eprintln!("[chat] 同步历史落库失败: {err}");
      } else {
        added += 1;
      }
    }
    eprintln!(
      "[chat] 历史同步 thread={thread} 上游={} 条 落库={added} 媒体={media_count} {:?}",
      msgs.len(),
      started.elapsed()
    );
    self.history(account_id, Some(&thread))
  }

  /// 这条上游会话是不是只读（`can_send_messages=false`）。
  ///
  /// 只查本地缓存的会话列表：**不联网**。缓存没命中就返回 `None`（不知道），
  /// 交给上游裁决——真被拒了走 409 那条路，同样落 `failed`，不会假装发出去。
  fn read_only_hint(&self, account_id: &str, thread: &str) -> Option<String> {
    let thread = upstream_session_id(thread)?;
    let page = crate::muse::threads::cached_sessions(account_id)?;
    let session = page.sessions.iter().find(|s| s.id == thread)?;
    if session.can_send_messages {
      return None;
    }
    Some(
      session
        .read_only_reason
        .clone()
        .unwrap_or_else(|| "view-only".to_string()),
    )
  }

  /// 返回 turn_id。同步阶段的错误（没有出口、没有 cookie、只读会话）直接返回给调用方。
  pub fn start(
    &self,
    app: AppHandle,
    account_id: String,
    prompt: String,
    thread_id: Option<String>,
  ) -> Result<String, String> {
    let prompt = prompt.trim().to_string();
    if prompt.is_empty() {
      return Err("消息不能为空".to_string());
    }
    let thread = thread_id
      .map(|s| s.trim().to_string())
      .filter(|s| !s.is_empty())
      .unwrap_or_else(|| "default".to_string());

    // 先构造会话：出口缺失 / cookie 缺失在这一步就失败，不会留下半截 turn。
    let _session = self.registry.session(&account_id)?;

    // 发之前先判可发性：只读会话连库都不该记成「已发送」。
    // 仍然落一行 `failed`——用户写的话不能凭空消失，界面给「重试」。
    if let Some(reason) = self.read_only_hint(&account_id, &thread) {
      let saved =
        self
          .store
          .append_message_full(&account_id, &thread, "user", &prompt, None, "failed")?;
      eprintln!(
        "[muse] chat_blocked message={} thread={} reason={reason}",
        saved.id, thread
      );
      return Err(format!(
        "此会话只读（{reason}）：上游不允许在这里发消息，请到主会话继续"
      ));
    }

    // 先落 `pending`：上游接受之前，这条消息不算「已发送」。
    let saved =
      self
        .store
        .append_message_full(&account_id, &thread, "user", &prompt, None, "pending")?;
    self.spawn_turn(app, account_id, prompt, thread, saved.id)
  }

  /// 重发一条 `failed` 的用户消息：内容、线程原样再发一次，状态先回 `pending`。
  pub fn retry(&self, app: AppHandle, message_id: &str) -> Result<String, String> {
    let msg = self
      .store
      .get_message(message_id)?
      .ok_or_else(|| "这条消息不在本地库里".to_string())?;
    if msg.role != "user" {
      return Err("只能重发自己发的消息".to_string());
    }
    if msg.state != "failed" {
      return Err(format!("这条消息是 {} 状态，不用重试", msg.state));
    }
    self.registry.session(&msg.account_id)?;
    self.store.set_message_state(&msg.id, "pending")?;
    self.spawn_turn(app, msg.account_id, msg.content, msg.thread_id, msg.id)
  }

  fn spawn_turn(
    &self,
    app: AppHandle,
    account_id: String,
    prompt: String,
    thread: String,
    message_id: String,
  ) -> Result<String, String> {
    let session = self.registry.session(&account_id)?;
    let turn_id = uuid::Uuid::new_v4().to_string();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    {
      let app = app.clone();
      let account_id = account_id.clone();
      let turn_id = turn_id.clone();
      tauri::async_runtime::spawn(async move {
        while let Some(delta) = rx.recv().await {
          let _ = app.emit(
            "chat_delta",
            ChatDelta {
              turn_id: turn_id.clone(),
              account_id: account_id.clone(),
              delta,
            },
          );
        }
      });
    }

    let store = Arc::clone(&self.store);
    let gate = Arc::clone(&self.gate);
    let turns = Arc::clone(&self.turns);
    let data_dir = self.data_dir.clone();
    let account_for_task = account_id.clone();
    let turn_for_task = turn_id.clone();
    let message_for_task = message_id.clone();
    // 上游 session id：`local-` 前缀的是「本地新建、上游还不知道」的会话，
    // 不能当 session_id 发给上游；纯 uuid / default 才发。
    let upstream_session = upstream_session_id(&thread);

    let handle = tauri::async_runtime::spawn(async move {
      let permit = gate.acquire().await;
      let outcome = session
        .send(&prompt, upstream_session.as_deref(), Some(tx))
        .await;
      drop(permit);

      let mut error_kind: Option<String> = None;
      let (text, media, error) = match outcome {
        ProtocolOutcome::Ok(reply) => {
          let media = session.persist_media(&data_dir, &reply.media).await;
          if let Err(err) = store.append_message_with_media(
            &account_for_task,
            &thread,
            "assistant",
            &reply.text,
            Some(&media),
          ) {
            eprintln!("[chat] 落库回复失败: {err}");
          }
          // 上游接受了：这条用户消息才算 sent。
          if let Err(err) = store.set_message_state(&message_for_task, "sent") {
            eprintln!("[chat] 改消息状态失败: {err}");
          }
          (reply.text, media, None)
        }
        ProtocolOutcome::NeedsAuth(raw) => {
          let _ = store.set_message_state(&message_for_task, "failed");
          error_kind = Some("auth".to_string());
          (
            String::new(),
            Vec::new(),
            Some(clip(humanize_error(&raw).0)),
          )
        }
        ProtocolOutcome::FallbackWebView(raw) => {
          let _ = store.set_message_state(&message_for_task, "failed");
          let (human, kind) = humanize_error(&raw);
          eprintln!("[muse] chat_failed message={message_for_task} raw={raw}");
          error_kind = kind;
          (String::new(), Vec::new(), Some(clip(human)))
        }
        ProtocolOutcome::NeedsApproval {
          partial_text,
          approval,
          ..
        } => {
          // 审批不是错误：上游已经收下这条消息，只是要权限才能继续。
          if !partial_text.trim().is_empty() {
            if let Err(err) =
              store.append_message(&account_for_task, &thread, "assistant", &partial_text)
            {
              eprintln!("[chat] 落库审批前半段失败: {err}");
            }
          }
          let _ = store.set_message_state(&message_for_task, "sent");
          let _ = app.emit(
            "approval_needed",
            ApprovalNeeded {
              account_id: account_for_task.clone(),
              thread_id: thread.clone(),
              partial_text: partial_text.clone(),
              approval,
            },
          );
          (
            String::new(),
            Vec::new(),
            Some("上游要求权限审批：在审批面板里选一项后重新发送可继续".to_string()),
          )
        }
      };

      eprintln!(
        "[muse] chat_done turn={} message={} media={} text={}B error={:?} kind={:?}",
        turn_for_task,
        message_for_task,
        media.len(),
        text.len(),
        error,
        error_kind
      );
      let _ = app.emit(
        "chat_done",
        ChatDone {
          turn_id: turn_for_task.clone(),
          account_id: account_for_task.clone(),
          message_id: message_for_task.clone(),
          text,
          media,
          error,
          error_kind,
        },
      );

      if let Ok(mut map) = turns.lock() {
        map.remove(&turn_for_task);
      }
    });

    if let Ok(mut map) = self.turns.lock() {
      map.insert(turn_id.clone(), (handle, message_id));
    }
    Ok(turn_id)
  }

  pub fn cancel(&self, turn_id: &str) -> Result<(), String> {
    let entry = {
      let mut map = self.turns.lock().map_err(|e| e.to_string())?;
      map.remove(turn_id)
    };
    match entry {
      Some((handle, message_id)) => {
        handle.abort();
        // 用户主动停止：消息确实发出去过，不算失败（不然会挂个没意义的「重试」）。
        let _ = self.store.set_message_state(&message_id, "sent");
        Ok(())
      }
      None => Err(format!("turn {turn_id} 不在运行中")),
    }
  }

  pub fn threads(&self, account_id: &str) -> Result<Vec<crate::store::db::ThreadRow>, String> {
    self.store.list_threads(account_id)
  }

  pub fn running_turns(&self) -> usize {
    self.turns.lock().map(|map| map.len()).unwrap_or(0)
  }
}

#[cfg(test)]
mod tests {
  use super::{humanize_error, upstream_session_id};

  #[test]
  fn local_threads_are_not_sent_as_upstream_session() {
    assert_eq!(upstream_session_id("default"), None);
    assert_eq!(upstream_session_id(""), None);
    assert_eq!(upstream_session_id("local-abc"), None);
    assert_eq!(
      upstream_session_id("67e0ad07-571f-4bd3-b865-84925dbe5904").as_deref(),
      Some("67e0ad07-571f-4bd3-b865-84925dbe5904")
    );
  }

  #[test]
  fn read_only_409_becomes_human_text() {
    let raw = "Muse chat.stream 返回 HTTP 409: {\"error\":{\"code\":\"read_only_session\",\"message\":\"this conversation is view-only\"},\"ok\":false}";
    let (text, kind) = humanize_error(raw);
    assert_eq!(kind.as_deref(), Some("read_only_session"));
    assert!(!text.contains('{'), "不能把 JSON 给界面: {text}");
    assert!(text.contains("只读"), "{text}");
  }

  #[test]
  fn other_upstream_error_keeps_head_and_code_only() {
    let raw =
      "Muse chat.stream 返回 HTTP 400: {\"error\":{\"code\":\"invalid_params\"},\"ok\":false}";
    let (text, kind) = humanize_error(raw);
    assert_eq!(
      text, "Muse chat.stream 返回 HTTP 400（invalid_params）",
      "{text}"
    );
    assert_eq!(kind.as_deref(), Some("invalid_params"));
  }
}
