//! dev 自检：`MUSE_LOGIN_SELFTEST=1` 启动时自动跑一遍「两个账号 profile 互不覆盖」。
//!
//! 它不会碰任何真实账号：起两个登录窗口 → 各自用 `document.cookie` 写一条
//! `mm_probe=<tag>` → 分别从两个 data store 里读回来 → 断言 A 只看得到 A 的、
//! B 只看得到 B 的。这样能在没有 muse.ai 登录态的情况下验证：
//! 1) `data_store_identifier` 真的按账号隔离；2) objc2 读 cookie 的桥是通的；
//! 3) 拼 header 的过滤/排序逻辑在真实数据上跑得通。
//!
//! 只在 debug 构建 + macOS 下编译，release 包里不存在这段代码。

use tauri::{AppHandle, Manager};

use super::login::LoginManager;

pub fn spawn(app: AppHandle) {
  tauri::async_runtime::spawn(async move {
    if let Err(err) = run(app).await {
      eprintln!("[selftest] 失败: {err}");
    }
  });
}

async fn run(app: AppHandle) -> Result<(), String> {
  let login = app.state::<LoginManager>();
  let uuid_a = login.start(&app, "selftest-a")?;
  let uuid_b = login.start(&app, "selftest-b")?;
  eprintln!("[selftest] windows a={uuid_a} b={uuid_b}");

  // 等页面加载完（登录页要联网；失败的话 eval 会打在错误页上，下面会看出来）。
  tokio::time::sleep(std::time::Duration::from_secs(8)).await;

  for (uuid, tag) in [(&uuid_a, "A"), (&uuid_b, "B")] {
    let label = format!("login-{}", &uuid[..8]);
    let Some(window) = app.get_webview_window(&label) else {
      eprintln!("[selftest] 窗口 {label} 已不存在");
      continue;
    };
    let js = format!("document.cookie = 'mm_probe={tag}; path=/; max-age=600'; 'ok'");
    match window.eval(&js) {
      Ok(()) => eprintln!("[selftest] 已向 {uuid} 写入 mm_probe={tag}"),
      Err(err) => eprintln!("[selftest] 写入 {uuid} 失败: {err}"),
    }
  }

  tokio::time::sleep(std::time::Duration::from_secs(2)).await;

  let a = super::login::read_raw(&app, &uuid_a).await?;
  let b = super::login::read_raw(&app, &uuid_b).await?;
  let names = |set: &[super::login::RawCookie]| {
    set
      .iter()
      .map(|c| format!("{}@{}", c.name, c.domain))
      .collect::<Vec<_>>()
      .join(", ")
  };
  eprintln!("[selftest] store A ({} 条): {}", a.len(), names(&a));
  eprintln!("[selftest] store B ({} 条): {}", b.len(), names(&b));

  let a_has_a = a.iter().any(|c| c.name == "mm_probe" && c.value == "A");
  let a_has_b = a.iter().any(|c| c.name == "mm_probe" && c.value == "B");
  let b_has_b = b.iter().any(|c| c.name == "mm_probe" && c.value == "B");
  let b_has_a = b.iter().any(|c| c.name == "mm_probe" && c.value == "A");

  let verdict = if a_has_a && b_has_b && !a_has_b && !b_has_a {
    "PASS：两个 profile 的 cookie 互不覆盖"
  } else {
    "FAIL：profile 隔离不成立（或页面没加载成功导致 probe 没写进去）"
  };
  eprintln!("[selftest] {verdict}");
  eprintln!(
    "[selftest] header A = {:?}",
    super::login::cookie_header_from(&a)
  );
  eprintln!(
    "[selftest] header B = {:?}",
    super::login::cookie_header_from(&b)
  );

  // 收尾：验证 cancel 关窗 + 清理，以及「窗口被关掉后 check 不再空转」。
  login.cancel(&app, &uuid_a).await?;
  login.cancel(&app, &uuid_b).await?;
  let a_open = login.is_open(&app, &uuid_a);
  let b_open = login.is_open(&app, &uuid_b);
  let closed_err = match login.check(&app, &uuid_a).await {
    Err(err) => err,
    Ok(_) => "<意外：关窗后 check 仍返回 Ok>".to_string(),
  };
  let cancelled = !a_open && !b_open && closed_err.contains("窗口已关闭");
  eprintln!("[selftest] cancel 后 a_open={a_open} b_open={b_open} check_err={closed_err:?}");
  eprintln!(
    "[selftest] {}",
    if cancelled {
      "PASS：取消登录会关窗清理，且轮询会收到「窗口已关闭」"
    } else {
      "FAIL：取消登录后窗口/轮询状态不对"
    }
  );
  Ok(())
}
