//! Muse 协议层。
//!
//! 结构：
//! - `endpoints`  上游常量唯一真相
//! - `types`      跨层数据形状
//! - `http`       HTTP 客户端（出口必填、fail-closed）
//! - `creds`      账号级网关凭证缓存
//! - `session`    一个账号的运行时视图（出口 + cookie + 串行锁）
//! - `login`      应用内登录：每账号一个 data store，从 profile 里读 cookie
//! - `threads`    上游会话列表（/api/session/list）
//! - `approvals`  上游权限审批（/approvals 待办 + decide 回包）
//! - `probe`      出口自证（按账号出口请求公网 IP 回显）
//! - `legacy`     从「叠号」移植的协议实现（Noise / 分片上传 / 事件流）
//!
//! `legacy` 是**移植资产**，不是可以随手重写的东西：Task 1 起按方案逐段裁剪，
//! 裁掉的东西才允许重写。

pub mod approvals;
pub mod avatar;
pub mod avatar_webview;
pub mod creds;
pub mod endpoints;
pub mod http;
pub mod legacy;
pub mod login;
pub mod probe;
pub mod quota;
pub mod session;
pub mod threads;
pub mod types;

#[cfg(test)]
mod fixture_tests;

#[cfg(all(debug_assertions, target_os = "macos"))]
pub mod login_selftest;

pub use session::AccountSession;
pub use types::{ProtocolOutcome, ProtocolReply};
