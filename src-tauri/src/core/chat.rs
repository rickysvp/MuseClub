//! 发送编排：一条消息 = 一个 turn，可取消，流式回调。
//!
//! 取消的实现是 abort 掉 turn 的任务（协议层没有「半路取消」的帧），
//! 所以要保证 abort 之后状态是干净的：消息落库和事件都只在这一个任务里做。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::Semaphore;

use crate::core::registry::Registry;
use crate::muse::types::ProtocolOutcome;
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
  pub text: String,
  pub error: Option<String>,
}

pub struct ChatService {
  store: Arc<Store>,
  registry: Arc<Registry>,
  turns: Arc<Mutex<HashMap<String, tauri::async_runtime::JoinHandle<()>>>>,
  gate: Arc<Semaphore>,
}

impl ChatService {
  pub fn new(store: Arc<Store>, registry: Arc<Registry>) -> Self {
    let concurrency = store.settings().global_concurrency.max(1) as usize;
    Self {
      store,
      registry,
      turns: Arc::new(Mutex::new(HashMap::new())),
      gate: Arc::new(Semaphore::new(concurrency)),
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

  /// 返回 turn_id。同步阶段的错误（没有出口、没有 cookie）直接返回给调用方。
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
    let session = self.registry.session(&account_id)?;
    self
      .store
      .append_message(&account_id, &thread, "user", &prompt)?;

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
    let account_for_task = account_id.clone();
    let turn_for_task = turn_id.clone();

    let handle = tauri::async_runtime::spawn(async move {
      let permit = gate.acquire().await;
      let outcome = session.send(&prompt, Some(tx)).await;
      drop(permit);

      let (text, error) = match outcome {
        ProtocolOutcome::Ok(reply) => {
          if let Err(err) =
            store.append_message(&account_for_task, &thread, "assistant", &reply.text)
          {
            eprintln!("[chat] 落库回复失败: {err}");
          }
          (reply.text, None)
        }
        ProtocolOutcome::NeedsAuth(msg) => (String::new(), Some(msg)),
        ProtocolOutcome::FallbackWebView(msg) => (String::new(), Some(msg)),
        ProtocolOutcome::NeedsApproval { partial_text, .. } => (
          partial_text.clone(),
          Some("需要审批：Task 1 起接审批流".to_string()),
        ),
      };

      let _ = app.emit(
        "chat_done",
        ChatDone {
          turn_id: turn_for_task.clone(),
          account_id: account_for_task.clone(),
          text,
          error,
        },
      );

      if let Ok(mut map) = turns.lock() {
        map.remove(&turn_for_task);
      }
    });

    if let Ok(mut map) = self.turns.lock() {
      map.insert(turn_id.clone(), handle);
    }
    Ok(turn_id)
  }

  pub fn cancel(&self, turn_id: &str) -> Result<(), String> {
    let handle = {
      let mut map = self.turns.lock().map_err(|e| e.to_string())?;
      map.remove(turn_id)
    };
    match handle {
      Some(handle) => {
        handle.abort();
        Ok(())
      }
      None => Err(format!("turn {turn_id} 不在运行中")),
    }
  }

  pub fn running_turns(&self) -> usize {
    self.turns.lock().map(|map| map.len()).unwrap_or(0)
  }
}
