//! debug 构建的离屏截图钩子（`MUSE_UI_SNAPSHOT=<png 路径>`）。
//!
//! 走 `WKWebView.takeSnapshotWithConfiguration:`，拿到的是 WebView 自己合成的那一帧：
//! 不依赖屏幕录制权限（TCC），也不受锁屏 / 显示器休眠影响——`screencapture` 在锁屏时
//! 只会给一张全黑图，验收截图就没法交付了。这里直接落地 PKG。
//!
//! 只在 macOS + debug 构建里存在；release 二进制不含这段代码。

use std::ffi::c_void;

use objc2::msg_send;
use objc2::runtime::AnyObject;
use objc2_web_kit::WKWebView;

/// 抓一张 WebView 快照写到 `path`（异步回调里落盘，失败只打日志）。
pub fn snapshot(webview: *mut c_void, path: String) {
  if webview.is_null() {
    eprintln!("[snapshot] webview 句柄为空，跳过");
    return;
  }
  unsafe {
    let wv = &*(webview as *const WKWebView);
    let cfg: *mut AnyObject = msg_send![objc2::class!(WKSnapshotConfiguration), new];
    let block = block2::RcBlock::new(move |image: *mut AnyObject, err: *mut AnyObject| {
      if image.is_null() {
        eprintln!("[snapshot] takeSnapshot 失败 err={err:?}");
        return;
      }
      let tiff: *mut AnyObject = msg_send![image, TIFFRepresentation];
      if tiff.is_null() {
        eprintln!("[snapshot] NSImage 没有 TIFF 表示");
        return;
      }
      let rep: *mut AnyObject = msg_send![objc2::class!(NSBitmapImageRep), imageRepWithData: tiff];
      let props: *mut AnyObject = msg_send![objc2::class!(NSDictionary), dictionary];
      // NSBitmapImageFileTypePNG == 4
      let png: *mut AnyObject = msg_send![rep, representationUsingType: 4usize, properties: props];
      if png.is_null() {
        eprintln!("[snapshot] PNG 编码失败");
        return;
      }
      let len: usize = msg_send![png, length];
      let bytes: *const u8 = msg_send![png, bytes];
      if len == 0 || bytes.is_null() {
        eprintln!("[snapshot] PNG 数据为空");
        return;
      }
      let data = std::slice::from_raw_parts(bytes, len);
      match std::fs::write(&path, data) {
        Ok(()) => eprintln!("[snapshot] 已写 {path}（{len}B）"),
        Err(err) => eprintln!("[snapshot] 写 {path} 失败: {err}"),
      }
    });
    let _: () = msg_send![wv, takeSnapshotWithConfiguration: cfg, completionHandler: &*block];
  }
}

/// 把 `MUSE_UI_SNAPSHOT` 排进自检时间线：到点由主线程抓一帧。
pub fn schedule(window: tauri::WebviewWindow, at_ms: u64, path: String) {
  tauri::async_runtime::spawn(async move {
    tokio::time::sleep(std::time::Duration::from_millis(at_ms)).await;
    // 屏幕锁着 / 窗口被遮住时 WebKit 会挂起 JS：异步回调（额度回执）要等一次脚本
    // 执行才会跑完，重绘也要等一次。所以提前 10s 与 2s 各冲一次队列再抓帧。
    let _ = window.eval("void document.body.offsetHeight;");
    tokio::time::sleep(std::time::Duration::from_millis(8000)).await;
    let _ = window.eval("void document.body.offsetHeight;");
    tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
    let res = window.with_webview(move |webview| {
      snapshot(webview.inner(), path);
    });
    if let Err(err) = res {
      eprintln!("[snapshot] with_webview 失败: {err}");
    }
  });
}
