//! Muse Club —— 只服务单个 provider 的多账号桌面端。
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
      // debug 构建允许用 MUSE_DATA_DIR 指到临时目录（截图「无账号」空态用），
      // release 永远走真实的 app_data_dir，不引入任何外部可控路径。
      #[cfg(debug_assertions)]
      let data_dir = match std::env::var("MUSE_DATA_DIR") {
        Ok(raw) if !raw.trim().is_empty() => PathBuf::from(raw.trim()),
        _ => app
          .path()
          .app_data_dir()
          .map_err(|e| format!("取应用数据目录失败: {e}"))?,
      };
      #[cfg(not(debug_assertions))]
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

      // 上游推审批事件（approvals.snapshot 等）时，只通知前端去刷待审批列表：
      // 不在流式过程中另开 Noise 连接（网关会踢掉正在用的那条）。
      {
        let app_handle = app.handle().clone();
        crate::muse::legacy::set_approval_hook(std::sync::Arc::new(move || {
          let _ = tauri::Emitter::emit(&app_handle, "approvals_changed", ());
        }));
      }

      // dev 自检（只 debug 构建有）：点真实控件，不绕过前端 handler。
      // 桌面点击在这台机器上会误触别的窗口，所以一律用 eval 点自己的 DOM；
      // 时序由 Rust 侧 tokio 计时驱动（窗口被遮住时前端 setTimeout 会被 WebKit 节流）。
      #[cfg(debug_assertions)]
      if let Some(window) = app.get_webview_window("main") {
        let steps = ui_selftest_steps();
        if !steps.is_empty() {
          tauri::async_runtime::spawn(async move {
            let mut elapsed = 0u64;
            for (at, js) in &steps {
              eprintln!("[ui-selftest] step@{at}ms {js}");
            }
            for (at, js) in steps {
              let wait = at.saturating_sub(elapsed);
              if wait > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
              }
              elapsed = at;
              if let Err(err) = window.eval(&js) {
                eprintln!("[ui-selftest] step@{at}ms 失败: {err}");
              }
            }
          });
        }
      }

      // 离屏截图（debug 专用）：锁屏 / 显示器休眠时 `screencapture` 只能拿到黑图，
      // 验收截图改从 WebView 自己取一帧。
      #[cfg(all(debug_assertions, target_os = "macos"))]
      if let Ok(path) = std::env::var("MUSE_UI_SNAPSHOT") {
        if !path.trim().is_empty() {
          if let Some(window) = app.get_webview_window("main") {
            let ms = std::env::var("MUSE_UI_SNAPSHOT_MS")
              .ok()
              .and_then(|raw| raw.trim().parse::<u64>().ok())
              .unwrap_or(12_000);
            crate::core::snapshot::schedule(window, ms, path.trim().to_string());
          }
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
      commands::avatar_refresh,
      commands::account_remove,
      commands::account_update,
      commands::import_cookies,
      commands::login_start,
      commands::login_check,
      commands::login_cancel,
      commands::status_refresh,
      commands::quota_states,
      commands::chat_send,
      commands::chat_history,
      commands::chat_sync,
      commands::media_bytes,
      commands::chat_retry,
      commands::chat_cancel,
      commands::thread_list,
      commands::account_pause,
      commands::approval_list,
      commands::approval_decide,
      commands::account_overview,
      commands::egress_ip,
      commands::quota_diagnose,
      commands::perm_status,
      commands::perm_request,
      #[cfg(debug_assertions)]
      commands::debug_note,
      commands::settings_get,
      commands::settings_set,
      commands::export,
    ])
    .run(tauri::generate_context!())
    .expect("Muse Club 启动失败");
}

/// dev 自检步骤：把环境变量翻译成 (相对启动的毫秒, JS) 列表，由 Rust 侧顺序 eval。
#[cfg(debug_assertions)]
fn ui_selftest_steps() -> Vec<(u64, String)> {
  let mut steps: Vec<(u64, String)> = Vec::new();
  let at = |name: &str, default_ms: u64| -> u64 {
    std::env::var(name)
      .ok()
      .and_then(|raw| raw.trim().parse::<u64>().ok())
      .unwrap_or(default_ms)
  };
  let base = at("MUSE_UI_DELAY_MS", 3_000);

  // 通用的状态播报器：任何一步之后都能把「选中会话 / 消息数 / 焦点」打回 stdout。
  const NOTE_FN: &str = "window.__mmNote=(tag)=>{window.__TAURI__.core.invoke('debug_note',{text:'note@'+tag+' thread='+(document.querySelector('.trow.on')?.dataset.threadId??'-')+' msgs='+document.querySelectorAll('#messages .msg').length+' gap='+(()=>{const m=document.getElementById('chat-scroll');return m?Math.round(m.scrollHeight-m.scrollTop-m.clientHeight):-1;})()+' jump='+(!document.getElementById('jump-latest').hidden)+' focus='+(document.activeElement?.id||document.activeElement?.tagName)+' dialog='+(document.querySelector('dialog[open]')?.id??'none')});};";

  // ---- t=base：一次性动作（主题、开弹窗、看大图、暂停、点某个选择器）
  let mut first: Vec<String> = vec![NOTE_FN.to_string()];
  if let Ok(raw) = std::env::var("MUSE_UI_THEME") {
    let theme: String = raw
      .trim()
      .chars()
      .filter(|c| c.is_ascii_alphabetic())
      .collect();
    if theme == "system" {
      first.push("localStorage.removeItem('mm.theme');".to_string());
    } else if theme == "light" || theme == "dark" {
      first.push(format!(
        "localStorage.setItem('mm.theme','{theme}');document.documentElement.dataset.theme='{theme}';"
      ));
    }
  }
  if std::env::var("MUSE_UI_SAVE_EDIT").is_ok() {
    first.push("document.getElementById('btn-edit')?.click();".to_string());
    steps.push((
      base + 1_200,
      "document.getElementById('edit-form')?.requestSubmit();".to_string(),
    ));
  } else if std::env::var("MUSE_UI_OPEN_EDIT").is_ok() {
    first.push("document.getElementById('btn-edit')?.click();".to_string());
  }
  if std::env::var("MUSE_UI_OPEN_LIGHTBOX").is_ok() {
    first.push("document.querySelector('#messages img')?.click();".to_string());
  }
  if std::env::var("MUSE_UI_PAUSE").is_ok() {
    first.push("document.getElementById('btn-pause')?.click();".to_string());
  }
  if let Ok(raw) = std::env::var("MUSE_UI_CLICK") {
    let sel: String = raw
      .trim()
      .chars()
      .filter(|c| {
        c.is_ascii_alphanumeric()
          || matches!(c, '#' | '.' | '-' | '_' | '[' | ']' | '=' | '"' | '\'')
      })
      .collect();
    if !sel.is_empty() {
      first.push(format!("document.querySelector('{sel}')?.click();"));
    }
  }
  // 任意 JS（dev 专用，例如把 status_refresh / approval_list 的返回值打进日志）
  if let Ok(js) = std::env::var("MUSE_UI_EVAL") {
    if !js.trim().is_empty() {
      steps.push((at("MUSE_UI_EVAL_MS", base + 1_500), js));
    }
  }
  // 注入一条审批请求走真实渲染路径（上游此刻没有待办时，用来验审批 sheet 的排版）
  if std::env::var("MUSE_UI_APPROVAL").is_ok() {
    steps.push((
      at("MUSE_UI_APPROVAL_MS", base + 2_000),
      "window.__mmShowApproval?.('demo');".to_string(),
    ));
  }
  if !first.is_empty() {
    steps.push((base, first.join("")));
  }

  // ---- 会话切换：id1 立即点，id1>id2 时 6 秒后再点 id2（列表异步回来，点前各重试一次）
  if let Ok(raw) = std::env::var("MUSE_UI_THREAD") {
    let clean = |part: &str| -> String {
      part
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect()
    };
    let mut chain = raw.split('>');
    let first_id = chain.next().map(clean).unwrap_or_default();
    let second_id = chain.next().map(clean).unwrap_or_default();
    let click = |id: &str| {
      format!("document.querySelector('#thread-list [data-thread-id=\"{id}\"]')?.click();")
    };
    if !first_id.is_empty() {
      steps.push((base + 1_000, click(&first_id)));
      steps.push((
        base + 2_600,
        "window.__mmNote?.('after-first');".to_string(),
      ));
      steps.push((base + 3_500, click(&first_id)));
      if !second_id.is_empty() {
        steps.push((base + 7_000, click(&second_id)));
        steps.push((
          base + 8_600,
          "window.__mmNote?.('after-second');".to_string(),
        ));
        steps.push((base + 9_000, click(&second_id)));
      }
    }
  }

  // ---- 键盘：按顺序派发真实 KeyboardEvent，每次之后把焦点/弹窗/选中态打回 stdout
  if let Ok(raw) = std::env::var("MUSE_UI_KEYS") {
    steps.push((
      base + 500,
      "window.__mmKeyNote=(k)=>{const q=(s)=>{const e=document.querySelector(s);return e?(e.id||e.dataset.threadId||e.dataset.id||e.tagName):'none'};window.__TAURI__.core.invoke('debug_note',{text:'key='+k+' focus='+(document.activeElement?.id||document.activeElement?.tagName||'none')+' dialog='+(document.querySelector('dialog[open]')?.id??'none')+' account='+(document.querySelector('.acct.sel')?.dataset.accountId??'-')+' thread='+(document.querySelector('.trow.on')?.dataset.threadId??'-')+' promptLen='+document.getElementById('prompt').value.length+' search='+document.getElementById('search').value});};".to_string(),
    ));
    let mut cursor = base + 2_000;
    for item in raw.split(';') {
      let mut fields = item.split('|');
      let name = fields.next().unwrap_or("").trim().to_string();
      let step: u64 = fields
        .next()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(1_500);
      cursor += step;
      if let Some(js) = key_event_js(&name) {
        steps.push((cursor, js));
        steps.push((cursor + 500, format!("window.__mmKeyNote?.('{name}');")));
      }
    }
  }

  // ---- 滚到顶部（验证「手动上滚不抢」与 ↓ 新消息 浮标）
  if std::env::var("MUSE_UI_SCROLL_TOP").is_ok() {
    let ms = at("MUSE_UI_SCROLL_MS", base + 12_000);
    steps.push((
      ms,
      "(()=>{const m=document.getElementById('messages');m.scrollTop=0;m.dispatchEvent(new Event('scroll'));})();"
        .to_string(),
    ));
  }

  // ---- 最后一次量尺寸
  if std::env::var("MUSE_UI_DUMP").is_ok() {
    steps.push((
      at("MUSE_UI_DUMP_MS", base + 3_000),
      DUMP_JS.replace("__AT__", "0"),
    ));
  }

  steps.sort_by_key(|(at, _)| *at);
  steps
}

/// 把 `meta+shift+a` / `down` / `escape` 翻译成一次真实的 KeyboardEvent 派发。
#[cfg(debug_assertions)]
fn key_event_js(raw: &str) -> Option<String> {
  let mut meta = false;
  let mut shift = false;
  let mut key = String::new();
  for part in raw.split('+') {
    match part.trim().to_ascii_lowercase().as_str() {
      "meta" | "cmd" => meta = true,
      "shift" => shift = true,
      "down" => key = "ArrowDown".to_string(),
      "up" => key = "ArrowUp".to_string(),
      "escape" | "esc" => key = "Escape".to_string(),
      "space" => key = " ".to_string(),
      "enter" | "return" => key = "Enter".to_string(),
      other if !other.is_empty() => key = other.to_string(),
      _ => {}
    }
  }
  if key.is_empty() {
    return None;
  }
  let key = js_quote(&key);
  Some(format!(
    "window.dispatchEvent(new KeyboardEvent('keydown',{{key:{key},metaKey:{meta},shiftKey:{shift},bubbles:true,cancelable:true}}));"
  ))
}

/// 只可能是一两个 ASCII 字符（字母/逗号/空格），手写引号即可，不引 serde。
#[cfg(debug_assertions)]
fn js_quote(raw: &str) -> String {
  let mut out = String::from("'");
  for ch in raw.chars() {
    match ch {
      '\\' => out.push_str("\\\\"),
      '\'' => out.push_str("\\'"),
      _ => out.push(ch),
    }
  }
  out.push('\'');
  out
}

/// 把界面尺寸 / 关键 DOM 数值打回 stdout（截图之外的自证材料）。
///
/// v5 数值对齐：三栏 208/248/1fr、strip 38、工具条 44、账号行 / 会话行 / composer 高度、
/// 以及「body 没有横向溢出」的硬证明（scrollWidth === clientWidth，且写了 document.title）。
#[cfg(debug_assertions)]
const DUMP_JS: &str = r#"(()=>{
  const box=(el)=>{if(!el)return 'na';const r=el.getBoundingClientRect();return Math.round(r.width)+'x'+Math.round(r.height);};
  const h=(el)=>el?Math.round(el.getBoundingClientRect().height):-1;
  const over=(el)=>{if(!el)return 'na';return el.scrollWidth+'/'+el.clientWidth+(el.scrollWidth>el.clientWidth?'!':'=');};
  const q=(sel)=>document.querySelector(sel);
  const rows=[...document.querySelectorAll('#thread-list .th')].map(r=>r.dataset.threadId+'|'+r.textContent.trim().replace(/\s+/g,' ')+'|'+Math.round(r.getBoundingClientRect().height));
  const imgs=[...document.querySelectorAll('#messages img')].map(i=>i.naturalWidth+'x'+i.naturalHeight);
  const stream=document.getElementById('chat-scroll');
  const gap=stream?Math.round(stream.scrollHeight-stream.scrollTop-stream.clientHeight):-1;
  const card=q('#messages .imgcard');
  const bub=q('#messages .me .bub');
  const cbox=q('#cbox');
  const onAcct=q('#account-list .acct.on');
  const pct=q('#account-list .acct.on .quota');
  const meter=q('#account-list .acct.on .meter');
  const foot=q('aside.side .foot');
  const aside=q('aside.side');
  const navs=[...document.querySelectorAll('aside.side .foot .nav')];
  const ava=q('#account-list .acct .ava img');
  const bar52=q('.bar');
  const side=q('aside.side');
  const list=q('section.list');
  const main=q('section.main');
  const body=document.body;
  const ok=body.scrollWidth===body.clientWidth;
  const win=box(document.getElementById('app'));
  const mdl=Math.round((side?side.getBoundingClientRect().width:0))+'/'+Math.round((list?list.getBoundingClientRect().width:0))+'/'+Math.round((main?main.getBoundingClientRect().width:0));
  const footOk=foot&&aside?foot.getBoundingClientRect().bottom<=aside.getBoundingClientRect().bottom+0.5:false;
  document.title='Muse Club · '+win+' · scroll='+body.scrollWidth+' client='+body.clientWidth+' · '+(ok?'no-h-overflow':'H-OVERFLOW');
  window.__TAURI__.core.invoke('debug_note',{text:'dump theme='+document.documentElement.dataset.theme
    +' title='+document.title
    +' body='+over(body)
    +' win='+win
    +' bar='+h(bar52)
    +' cols='+mdl
    +' side='+box(side)
    +' list='+box(list)
    +' main='+box(main)
    +' stream='+over(stream)
    +' composer='+h(q('.composer'))
    +' cbox='+h(cbox)
    +' acct='+h(q('#account-list .acct'))
    +' row='+h(q('#thread-list .th'))
    +' ava='+(ava?Math.round(ava.getBoundingClientRect().width)+'x'+Math.round(ava.getBoundingClientRect().height):'none')
    +' pct='+(pct?(pct.textContent??'-'):'-')
    +' pctFont='+(pct?getComputedStyle(pct).fontSize:'-')
    +' meter='+(meter?Math.round(meter.getBoundingClientRect().width)+'x'+Math.round(meter.getBoundingClientRect().height):'none')
    +' meterFill='+(q('#account-list .acct.on .meter i')?Math.round(q('#account-list .acct.on .meter i').getBoundingClientRect().width):-1)
    +' meterVsCard='+(meter&&onAcct?(Math.round(meter.getBoundingClientRect().width)===Math.round(onAcct.clientWidth-20)?'eq':'NE'):'na')
    +' cardInner='+(onAcct?onAcct.clientWidth-20:-1)
    +' ip='+(q('#account-list .acct.on .r2 .ip')?.textContent??'-')
    +' plan='+(q('#account-list .acct.on .r3')?.textContent??'-')
    +' pill='+(q('#egress-pill-text')?.textContent??'-')
    +' stats='+[q('#stat-threads')?.textContent,q('#stat-approvals')?.textContent,q('#stat-sync')?.textContent].join('|')
    +' foot='+box(foot)
    +' footInAside='+(footOk?'yes':'NO')
    +' footGap='+(foot&&aside?Math.round(aside.getBoundingClientRect().bottom-foot.getBoundingClientRect().bottom):-1)
    +' navs='+navs.map(n=>Math.round(n.getBoundingClientRect().height)+(n.getBoundingClientRect().bottom<=aside.getBoundingClientRect().bottom+0.5?'v':'X')).join(',')
    +' msgs='+document.querySelectorAll('#messages .turn').length
    +' days='+document.querySelectorAll('#messages .day').length
    +' gap='+gap
    +' imgs='+imgs.join(',')
    +' imgW='+(card?Math.round(card.getBoundingClientRect().width):-1)
    +' bubW='+(bub?Math.round(bub.getBoundingClientRect().width):-1)
    +' dialog='+(q('dialog[open]')?.id??'none')
    +' ths='+document.querySelectorAll('#thread-list .th').length
    +' arch='+document.querySelectorAll('#thread-list .th.archive').length
    +' listScroll='+Math.round(q('#thread-list')?.scrollHeight??0)+'/'+Math.round(q('#thread-list')?.clientHeight??0)
    +'\n  rows='+rows.join(' ; ')
    +'\n  avatarTitle='+(q('#avatar-src')?.textContent??'-')
  });
})();"#;
