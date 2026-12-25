//! 头像第三条路：屏幕外 WKWebView。
//!
//! 复用账号登录时那份 `WKWebsiteDataStore`（`accounts.store_uuid`），开一个 1×1、
//! 摆在屏幕外的窗口载 `https://muse.ai/`，等页面把 JS 跑完，再用
//! `evaluateJavaScript:completionHandler:` 读 DOM / `performance` / `localStorage` 里的头像地址。
//!
//! 为什么要真窗口：整页 WebKit 的 JS 在「不可见 / 被遮挡」时会挂起，`visible(false)`
//! 会拿到空结果，所以这里是「可见但摆到 -4000,-4000 的 1×1」。
//!
//! 只在 macOS 上有实现；其它平台直接返回原因，不假装成功。

#[derive(Debug, Clone)]
pub struct Hit {
  pub urls: Vec<String>,
  pub note: String,
}

const PROBE_JS: &str = r#"(()=>{
  const out = new Set();
  try{
    document.querySelectorAll('img[src]').forEach(i=>{
      const s=i.src||'';
      if(/^https?:/i.test(s) && !/\.svg(\?|$)/i.test(s)) out.add(s);
    });
  }catch(e){}
  try{
    document.querySelectorAll('[data-avatar],[data-avatar-url],[data-image-url]').forEach(e=>{
      const v=e.getAttribute('data-avatar')||e.getAttribute('data-avatar-url')||e.getAttribute('data-image-url');
      if(v && /^https?:/i.test(v)) out.add(v);
    });
  }catch(e){}
  try{
    for(const e of performance.getEntriesByType('resource')){
      const n=e.name||'';
      if(/^https?:/i.test(n) && /(avatar|profile|user|account)/i.test(n) && /\.(png|jpe?g|webp|gif)/i.test(n)) out.add(n);
    }
  }catch(e){}
  try{
    for(let i=0;i<localStorage.length;i++){
      const k=localStorage.key(i)||'';
      if(!/avatar/i.test(k)) continue;
      const v=localStorage.getItem(k)||'';
      if(/^https?:/i.test(v)) out.add(v);
    }
  }catch(e){}
  const list=[...out].slice(0,24);
  return JSON.stringify({urls:list, imgs:document.querySelectorAll('img').length, title:document.title, href:location.href});
})()"#;

#[cfg(target_os = "macos")]
pub async fn scan(app: &tauri::AppHandle, store_uuid: Option<&str>) -> Result<Hit, String> {
  use std::sync::mpsc;
  use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

  let label = format!(
    "avatar-probe-{}",
    &uuid::Uuid::new_v4().simple().to_string()[..8]
  );
  let uuid = match store_uuid.map(str::trim).filter(|s| !s.is_empty()) {
    Some(raw) => uuid::Uuid::parse_str(raw).map_err(|e| format!("账号的 store uuid 无效：{e}"))?,
    None => {
      return Err("账号没有记录登录时的 data store（旧账号），无法复用登录态".to_string());
    }
  };

  let url = url::Url::parse("https://muse.ai/").map_err(|e| format!("地址无效：{e}"))?;
  let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
    .title("avatar-probe")
    .inner_size(1.0, 1.0)
    .position(-4000.0, -4000.0)
    .decorations(false)
    .resizable(false)
    .focused(false)
    .data_store_identifier(*uuid.as_bytes());
  let window = builder
    .build()
    .map_err(|e| format!("开探测窗口失败：{e}"))?;

  // 页面要跑完 hydration 才会发账号信息请求；给 9 秒，再冲一次脚本队列。
  tokio::time::sleep(std::time::Duration::from_millis(9_000)).await;
  let _ = window.eval("void document.body.offsetHeight;");
  tokio::time::sleep(std::time::Duration::from_millis(1_200)).await;

  let (tx, rx) = mpsc::channel::<Result<String, String>>();
  let res = window.with_webview(move |webview| unsafe {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSString;
    use objc2_web_kit::WKWebView;

    let wv = &*(webview.inner() as *const WKWebView);
    let js = NSString::from_str(PROBE_JS);
    let block = block2::RcBlock::new(move |value: *mut AnyObject, err: *mut AnyObject| {
      if value.is_null() {
        let msg = if err.is_null() {
          "evaluateJavaScript 返回空".to_string()
        } else {
          format!("evaluateJavaScript 报错：{err:?}")
        };
        let _ = tx.send(Err(msg));
        return;
      }
      let cstr: *const std::os::raw::c_char = msg_send![value, UTF8String];
      if cstr.is_null() {
        let _ = tx.send(Err("JS 返回值不是字符串".to_string()));
        return;
      }
      let raw = std::ffi::CStr::from_ptr(cstr).to_string_lossy().to_string();
      let _ = tx.send(Ok(raw));
    });
    let _: () = msg_send![wv, evaluateJavaScript: &*js, completionHandler: &*block];
  });
  if let Err(err) = res {
    let _ = app.get_webview_window(&label).map(|w| w.close());
    return Err(format!("注入探测脚本失败：{err}"));
  }

  let raw = match rx.recv_timeout(std::time::Duration::from_secs(12)) {
    Ok(Ok(raw)) => raw,
    Ok(Err(err)) => {
      let _ = app.get_webview_window(&label).map(|w| w.close());
      return Err(err);
    }
    Err(_) => {
      let _ = app.get_webview_window(&label).map(|w| w.close());
      return Err("探测脚本 12s 没有回执（页面没跑起来）".to_string());
    }
  };
  let _ = app.get_webview_window(&label).map(|w| w.close());

  #[derive(serde::Deserialize)]
  struct Raw {
    urls: Vec<String>,
    imgs: usize,
    title: String,
    href: String,
  }
  let parsed: Raw =
    serde_json::from_str(&raw).map_err(|e| format!("探测结果解析失败：{e} · {raw:.120}"))?;
  Ok(Hit {
    note: format!(
      "页面 img {} 个、候选 {} 个（{} · {}）",
      parsed.imgs,
      parsed.urls.len(),
      parsed.title,
      parsed.href
    ),
    urls: parsed.urls,
  })
}

#[cfg(not(target_os = "macos"))]
pub async fn scan(_app: &tauri::AppHandle, _store_uuid: Option<&str>) -> Result<Hit, String> {
  Err("非 macOS 平台没有 WKWebView，第三条路跳过".to_string())
}
