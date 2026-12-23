//! 联网冒烟（默认不跑）：`cargo test --test live_smoke -- --ignored --nocapture`
//!
//! 目的只有一个：确认「没有真实登录态」时，协议层给的是干净的 `NeedsAuth`，
//! 而不是挂死、panic 或悄悄降级。用的是直连（`MUSE_ALLOW_DIRECT=1`），
//! 因为这条测试跑在没有代理的机器上；生产路径不会这样。

use muse_manager_lib::muse::types::ProtocolOutcome;

fn direct() {
  // 测试进程内允许直连（真实 App 走设置项，默认 release 关）。
  std::env::set_var("MUSE_ALLOW_DIRECT", "1");
}

#[test]
#[ignore = "需要外网，手动跑"]
fn bogus_cookie_is_rejected_as_needs_auth() {
  direct();
  let cookie = std::env::var("MUSE_TEST_COOKIE").unwrap_or_else(|_| {
    "hatch_native_auth_state=bogus; hatch_native_auth_device=bogus".to_string()
  });
  let outcome = tauri::async_runtime::block_on(async {
    muse_manager_lib::muse::legacy::auth_check(None, &cookie).await
  });
  eprintln!("auth_check → {outcome:?}");
  assert!(
    matches!(outcome, ProtocolOutcome::NeedsAuth(_)),
    "假 cookie 必须被判成需要重新登录，实际: {outcome:?}"
  );
}

#[test]
#[ignore = "需要外网，手动跑"]
fn bogus_cookie_send_fails_closed_without_panicking() {
  direct();
  let cookie = std::env::var("MUSE_TEST_COOKIE").unwrap_or_else(|_| {
    "hatch_native_auth_state=bogus; hatch_native_auth_device=bogus".to_string()
  });
  let outcome = tauri::async_runtime::block_on(async {
    muse_manager_lib::muse::legacy::send_and_stream_reply(
      "live-smoke",
      None,
      &cookie,
      "ping",
      &[],
      None,
    )
    .await
  });
  eprintln!("send → {outcome:?}");
  // 没有登录态时，可能是 NeedsAuth，也可能是网关给了别的失败态；只要不是 Ok 就行。
  assert!(
    !matches!(outcome, ProtocolOutcome::Ok(_)),
    "假 cookie 不可能真的发出去: {outcome:?}"
  );
}
