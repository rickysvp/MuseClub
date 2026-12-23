//! Muse Manager —— 只服务单个 provider 的多账号桌面端。
//!
//! 硬约束（写进 README，超了就砍功能）：代码预算 ≈7,500 行、依赖 13~14 个、
//! 常驻内存 ≤120MB、冷启动 ≤1.2s、包体 ≤14MB。

pub mod commands;
pub mod core;
pub mod media;
pub mod muse;
pub mod net;
pub mod store;

use std::path::PathBuf;
use std::sync::Arc;

use tauri::Manager;

use crate::core::registry::Registry;
use crate::core::{scheduler, ChatService};
use crate::muse::login::LoginManager;
use crate::net::egress::{self, DirectUrlAdapter};
use crate::store::Store;

pub struct AppState {
  pub store: Arc<Store>,
  pub registry: Arc<Registry>,
  pub chat: Arc<ChatService>,
  pub data_dir: PathBuf,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
  tauri::Builder::default()
    .setup(|app| {
      let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("取应用数据目录失败: {e}"))?;
      std::fs::create_dir_all(&data_dir)?;

      let db_path = data_dir.join("accounts.db");
      let key_path = store::crypto::default_key_path(&data_dir);
      let store = Arc::new(Store::open(&db_path, &key_path)?);
      // 直连放行：debug 构建默认开（本地要能跑），release 默认关；
      // 持久化设置 / MUSE_ALLOW_DIRECT 都能覆盖。
      let settings = store.settings();
      egress::set_allow_direct(settings.allow_direct);
      eprintln!(
        "[boot] allow_direct={} egress={}",
        settings.allow_direct,
        if egress::direct_allowed() {
          "直连可用（未配置出口的账号会直连上游）"
        } else {
          "严格 fail-closed"
        }
      );
      let adapter = Arc::new(DirectUrlAdapter);
      let registry = Arc::new(Registry::new(Arc::clone(&store), adapter));
      let chat = Arc::new(ChatService::new(
        Arc::clone(&store),
        Arc::clone(&registry),
        data_dir.clone(),
      ));

      app.manage(AppState {
        store: Arc::clone(&store),
        registry: Arc::clone(&registry),
        chat: Arc::clone(&chat),
        data_dir: data_dir.clone(),
      });
      app.manage(LoginManager::new());

      // dev 自检：`MUSE_MEDIA_SELFTEST=<prompt>` 启动后自动用第一个账号发一句，
      // 用来验证「真实回复 → 媒体落盘 → chat_done → 气泡里出图」整条链路。
      // 只在 debug 构建里存在；release 不会带这段。
      #[cfg(debug_assertions)]
      if let Ok(prompt) = std::env::var("MUSE_MEDIA_SELFTEST") {
        let chat = Arc::clone(&chat);
        let handle = app.handle().clone();
        let store = Arc::clone(&store);
        tauri::async_runtime::spawn(async move {
          tokio::time::sleep(std::time::Duration::from_secs(3)).await;
          let Ok(accounts) = store.list_accounts() else {
            return;
          };
          let Some(account) = accounts
            .into_iter()
            .find(|a| a.cookie_fingerprint.is_some())
          else {
            eprintln!("[selftest] 没有可用账号");
            return;
          };
          eprintln!("[selftest] 用账号 {} 发: {prompt}", account.alias);
          match chat.start(handle, account.id.clone(), prompt, None) {
            Ok(turn) => eprintln!("[selftest] turn={turn}"),
            Err(err) => eprintln!("[selftest] 启动失败: {err}"),
          }
        });
      }

      scheduler::spawn(app.handle().clone(), registry, store);

      // dev 自检（只 debug 构建有）：点真实控件，不绕过前端 handler。
      //   MUSE_UI_OPEN_EDIT=1        打开「编辑账号」弹窗
      //   MUSE_UI_THREAD=<n>         把会话下拉切到第 n 项（0=默认会话，1..=上游会话）
      //   MUSE_UI_PAUSE=1            点一下暂停/启用
      // 桌面点击在这台机器上会误触别的窗口，所以用 eval 点自己的 DOM。
      #[cfg(debug_assertions)]
      if let Some(window) = app.get_webview_window("main") {
        let script = ui_selftest_script();
        if !script.is_empty() {
          let delay_ms = ui_selftest_delay_ms();
          tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            if let Err(err) = window.eval(&script) {
              eprintln!("[ui-selftest] eval 失败: {err}");
            } else {
              eprintln!("[ui-selftest] 已执行: {script}");
            }
          });
        }
      }

      #[cfg(all(debug_assertions, target_os = "macos"))]
      if std::env::var("MUSE_LOGIN_SELFTEST").is_ok() {
        crate::muse::login_selftest::spawn(app.handle().clone());
      }
      eprintln!("[boot] data_dir={}", data_dir.display());
      Ok(())
    })
    .invoke_handler(tauri::generate_handler![
      commands::account_list,
      commands::account_add,
      commands::account_remove,
      commands::account_update,
      commands::import_cookies,
      commands::login_start,
      commands::login_check,
      commands::login_cancel,
      commands::status_refresh,
      commands::chat_send,
      commands::chat_history,
      commands::chat_cancel,
      commands::thread_list,
      commands::account_pause,
      #[cfg(debug_assertions)]
      commands::debug_note,
      commands::settings_get,
      commands::settings_set,
      commands::export,
    ])
    .run(tauri::generate_context!())
    .expect("MuseManager 启动失败");
}

/// dev 自检脚本：把环境变量翻译成「点自己页面上的按钮」的 JS。没有变量就是空串。
#[cfg(debug_assertions)]
fn ui_selftest_script() -> String {
  let mut parts: Vec<String> = Vec::new();
  if std::env::var("MUSE_UI_SAVE_EDIT").is_ok() {
    // 打开弹窗 → 延迟提交表单，走真实 saveEdit（别名原样回写 = 只验证保存链路）。
    parts.push(
      "document.getElementById('btn-edit')?.click();setTimeout(()=>document.getElementById('edit-form')?.requestSubmit(),900);"
        .to_string(),
    );
  } else if std::env::var("MUSE_UI_OPEN_EDIT").is_ok() {
    parts.push("document.getElementById('btn-edit')?.click();".to_string());
  }
  if let Ok(raw) = std::env::var("MUSE_UI_THREAD") {
    // 按 value 切（不是下标）：上游会话列表是异步回来的，等它出现在 options 里再切。
    let id: String = raw
      .chars()
      .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
      .collect();
    if !id.is_empty() {
      parts.push(format!(
        "(()=>{{const id='{id}';const tick=(n)=>{{const s=document.getElementById('thread-select');if(!s)return;if([...s.options].some(o=>o.value===id)){{s.value=id;s.dispatchEvent(new Event('change'));}}else if(n<80){{setTimeout(()=>tick(n+1),500);}}}};tick(0);}})();"
      ));
    }
  }
  if std::env::var("MUSE_UI_DUMP").is_ok() {
    // 把下拉里的选项（值 + 文案）和当前选中值打回 stdout，用来确认会话列表真的画出来了。
    parts.push(
      r#"setTimeout(()=>window.__TAURI__.core.invoke('debug_note',{text:'threads='+[...document.querySelectorAll('#thread-select option')].map(o=>o.textContent+' <'+o.value+'>').join(' | ')+' selected='+document.getElementById('thread-select').value+' msgs='+document.querySelectorAll('#messages .msg').length+' gap='+(()=>{const m=document.getElementById('messages');return m.scrollHeight-m.scrollTop-m.clientHeight;})()+' imgs='+[...document.querySelectorAll('#messages img')].map(i=>i.naturalWidth+'x'+i.naturalHeight).join(',')}),2500);"#.to_string(),
    );
  }
  if std::env::var("MUSE_UI_PAUSE").is_ok() {
    // 暂停按钮没有专属 class，用 title 找（改了 title 文案这段也要跟着改）。
    parts.push(
      "document.querySelector('.account button[title=\"暂停这个账号\"], .account button[title=\"启用这个账号\"]')?.click();".to_string(),
    );
  }
  parts.join("")
}

#[cfg(debug_assertions)]
fn ui_selftest_delay_ms() -> u64 {
  // 等前端把账号、历史、会话列表都画出来再点；会话列表要等 Noise 请求回来。
  std::env::var("MUSE_UI_DELAY_MS")
    .ok()
    .and_then(|raw| raw.trim().parse::<u64>().ok())
    .unwrap_or(5_000)
}
