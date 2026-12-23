//! Muse Manager —— 只服务单个 provider 的多账号桌面端。
//!
//! 硬约束（写进 README，超了就砍功能）：代码预算 ≈7,500 行、依赖 13~14 个、
//! 常驻内存 ≤120MB、冷启动 ≤1.2s、包体 ≤14MB。

pub mod commands;
pub mod core;
pub mod muse;
pub mod net;
pub mod store;

use std::path::PathBuf;
use std::sync::Arc;

use tauri::Manager;

use crate::core::registry::Registry;
use crate::core::{scheduler, ChatService};
use crate::net::egress::DirectUrlAdapter;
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
      let adapter = Arc::new(DirectUrlAdapter);
      let registry = Arc::new(Registry::new(Arc::clone(&store), adapter));
      let chat = Arc::new(ChatService::new(Arc::clone(&store), Arc::clone(&registry)));

      app.manage(AppState {
        store: Arc::clone(&store),
        registry: Arc::clone(&registry),
        chat,
        data_dir: data_dir.clone(),
      });

      scheduler::spawn(app.handle().clone(), registry, store);
      eprintln!("[boot] data_dir={}", data_dir.display());
      Ok(())
    })
    .invoke_handler(tauri::generate_handler![
      commands::account_list,
      commands::account_add,
      commands::account_remove,
      commands::account_update,
      commands::import_cookies,
      commands::status_refresh,
      commands::chat_send,
      commands::chat_history,
      commands::chat_cancel,
      commands::settings_get,
      commands::settings_set,
      commands::export,
    ])
    .run(tauri::generate_context!())
    .expect("MuseManager 启动失败");
}
