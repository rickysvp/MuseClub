//! macOS 系统权限 preflight。
//!
//! 只做「查」和「把用户送到系统设置的那一页」，不伪造状态：
//! - 屏幕录制：`CGPreflightScreenCaptureAccess()`（TCC 真值，10.15+）
//! - 辅助功能：`AXIsProcessTrusted()`（TCC 真值）
//!
//! 深链用 `x-apple.systempreferences:…?Privacy_ScreenCapture|Privacy_Accessibility`，
//! 与 macOS 13+ 的系统设置面板一致。

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionStatus {
  pub screen_recording: bool,
  pub accessibility: bool,
}

#[cfg(target_os = "macos")]
mod imp {
  use super::PermissionStatus;
  use std::process::Command;

  #[link(name = "CoreGraphics", kind = "framework")]
  extern "C" {
    /// 只查询，不弹窗。
    fn CGPreflightScreenCaptureAccess() -> bool;
    /// 会弹系统授权提示，并把本 App 注册进「屏幕录制」列表。
    fn CGRequestScreenCaptureAccess() -> bool;
  }

  #[link(name = "ApplicationServices", kind = "framework")]
  extern "C" {
    fn AXIsProcessTrusted() -> bool;
  }

  pub fn status() -> PermissionStatus {
    PermissionStatus {
      // SAFETY: 两个都是无副作用、无参数的 C 查询函数。
      screen_recording: unsafe { CGPreflightScreenCaptureAccess() },
      accessibility: unsafe { AXIsProcessTrusted() },
    }
  }

  fn open_pane(anchor: &str) -> Result<(), String> {
    let url = format!("x-apple.systempreferences:com.apple.preference.security?{anchor}");
    Command::new("/usr/bin/open")
      .arg(&url)
      .status()
      .map_err(|e| format!("打开系统设置失败: {e}"))?;
    Ok(())
  }

  pub fn request(kind: &str) -> Result<(), String> {
    match kind {
      "screen" => {
        // 先真的问一次（用户才会在列表里看到本 App），再把手送到那一页。
        // SAFETY: 无参数查询/申请函数，返回值这里只用来自证。
        let granted = unsafe { CGRequestScreenCaptureAccess() };
        eprintln!("[perm] 屏幕录制申请结果 granted={granted}");
        open_pane("Privacy_ScreenCapture")
      }
      // 辅助功能的「申请」只能由系统在首次尝试辅助功能调用时弹，直接开面板。
      "accessibility" => open_pane("Privacy_Accessibility"),
      other => Err(format!("未知的权限类型: {other}")),
    }
  }
}

#[cfg(target_os = "macos")]
pub use imp::{request, status};

#[cfg(not(target_os = "macos"))]
pub fn status() -> PermissionStatus {
  PermissionStatus {
    screen_recording: false,
    accessibility: false,
  }
}

#[cfg(not(target_os = "macos"))]
pub fn request(_kind: &str) -> Result<(), String> {
  Err("只有 macOS 有这两个系统权限".to_string())
}
