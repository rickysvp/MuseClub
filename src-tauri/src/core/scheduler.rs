//! 单定时器调度器。
//!
//! 方案第四节第 3 条：不要「每账号一个 setInterval」。这里只有一个 1s tick，
//! 每 30 个 tick（≈30s）扫一次「谁该刷新了」，再按全局并发逐个 spawn。
//! 冷启动不做全量探测 —— `due_for_refresh` 只看 `last_checked_at` 过期的账号。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::Semaphore;

use crate::core::registry::Registry;
use crate::muse::session::account_turn_lock;
use crate::store::Store;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatusEvent {
  pub account_id: String,
  pub auth_state: String,
  pub quota_used: Option<i64>,
  pub quota_total: Option<i64>,
  pub detail: Option<String>,
}

const TICK: Duration = Duration::from_secs(1);
const SCAN_EVERY_TICKS: u32 = 30;

/// 空闲期也主动问一次「上游有没有新审批」。
///
/// Muse 的安全审批只存在于 `GET /approvals`；不开事件流就没人推，而客户端只在
/// 发送那一轮里顺带看一眼 —— 于是「需要你批准」的卡永远不会自己弹出来。
/// 这里独立轮询：待办集合有变化才发事件，避免前端白刷。
const APPROVAL_POLL: Duration = Duration::from_secs(12);

fn spawn_approval_poll(app: AppHandle, registry: Arc<Registry>) {
  tauri::async_runtime::spawn(async move {
    let mut last: HashMap<String, Vec<String>> = HashMap::new();
    let mut ticker = tokio::time::interval(APPROVAL_POLL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
      ticker.tick().await;
      let accounts = match registry.list() {
        Ok(list) => list,
        Err(_) => continue,
      };
      for account in accounts {
        if account.paused || account.cookie_fingerprint.is_none() {
          continue;
        }
        // 正在对话的账号不抢连接：网关会踢掉正在用的那条 Noise。
        if account_turn_lock(&account.id).try_lock().is_err() {
          continue;
        }
        let Ok(session) = registry.session(&account.id) else {
          continue;
        };
        let Ok(list) = session.pending_approvals().await else {
          continue;
        };
        let now: Vec<String> = list.iter().map(|r| r.approval_id.clone()).collect();
        if last.get(&account.id) != Some(&now) {
          eprintln!(
            "[scheduler] 账号 {} 待审批 {} 条",
            &account.id[..8],
            now.len()
          );
          last.insert(account.id.clone(), now);
          let _ = app.emit("approvals_changed", ());
        }
      }
    }
  });
}

pub fn spawn(app: AppHandle, registry: Arc<Registry>, store: Arc<Store>) {
  spawn_approval_poll(app.clone(), Arc::clone(&registry));
  tauri::async_runtime::spawn(async move {
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ticks: u32 = 0;

    loop {
      ticker.tick().await;
      ticks = ticks.wrapping_add(1);
      if ticks % SCAN_EVERY_TICKS != 0 {
        continue;
      }

      let settings = store.settings();
      let due = match registry.due_for_refresh(settings.poll_interval_minutes) {
        Ok(ids) => ids,
        Err(err) => {
          eprintln!("[scheduler] 扫描待刷新账号失败: {err}");
          continue;
        }
      };
      if due.is_empty() {
        continue;
      }

      let gate = Arc::new(Semaphore::new(settings.global_concurrency.max(1) as usize));
      for account_id in due {
        let registry = Arc::clone(&registry);
        let app = app.clone();
        let gate = Arc::clone(&gate);
        tauri::async_runtime::spawn(async move {
          let permit = match gate.acquire().await {
            Ok(permit) => permit,
            Err(_) => return,
          };
          let result = registry.refresh_status(&account_id).await;
          drop(permit);
          match result {
            Ok(snapshot) => {
              let _ = app.emit(
                "account_status",
                AccountStatusEvent {
                  account_id: snapshot.account_id,
                  auth_state: snapshot.auth_state,
                  quota_used: snapshot.quota_used,
                  quota_total: snapshot.quota_total,
                  detail: snapshot.detail,
                },
              );
            }
            Err(err) => {
              // 刷新失败不改库里的状态：交给下一次 tick 重试，避免把「网络故障」
              // 误写成「账号过期」。
              eprintln!("[scheduler] 刷新 {account_id} 失败: {err}");
            }
          }
        });
      }
    }
  });
}
