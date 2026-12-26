//! 临时诊断探针：用本机已登录账号跑一次真实发送，打印每一步的真实返回。
//! 仅手动运行：
//!   cargo test --test real_probe -- --ignored --nocapture
//! 不参与 CI；跑完即可删。

use std::path::PathBuf;

use muse_manager_lib::muse::session::AccountSession;
use muse_manager_lib::muse::types::ProtocolOutcome;
use muse_manager_lib::net::egress::EgressSpec;
use muse_manager_lib::store::Store;

fn app_dir() -> PathBuf {
  PathBuf::from(std::env::var("HOME").expect("HOME"))
    .join("Library/Application Support/com.rickylau.musemanager")
}

#[test]
#[ignore]
fn real_send_probe() {
  let dir = app_dir();
  let store =
    Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
  // 复刻 app 启动时的行为：把持久化设置灌进进程内开关。
  muse_manager_lib::net::egress::set_allow_direct(store.settings().allow_direct);
  println!("[probe] allow_direct={}", store.settings().allow_direct);
  let accounts = store.list_accounts().expect("list accounts");
  let account = accounts
    .iter()
    .find(|a| a.cookie_fingerprint.is_some())
    .expect("没有已登录的账号");
  println!(
    "[probe] account={} alias={} fp={:?} proxy={:?} auth={}",
    account.id, account.alias, account.cookie_fingerprint, account.proxy_url, account.auth_state
  );

  let cookie = store
    .cookie(&account.id)
    .expect("read cookie")
    .expect("cookie empty");
  println!(
    "[probe] cookie 长度={} 前缀={}",
    cookie.len(),
    cookie.chars().take(8).collect::<String>()
  );

  let spec = match account
    .proxy_url
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
  {
    Some(url) => EgressSpec {
      proxy: Some(url::Url::parse(url).expect("proxy url")),
      sticky: true,
      adapter: "probe",
    },
    None => EgressSpec::direct(),
  };
  let session = AccountSession::new(account.id.clone(), cookie, spec);
  println!(
    "[probe] egress={} direct={}",
    session.egress_label(),
    session.is_direct()
  );

  let rt = tokio::runtime::Runtime::new().expect("runtime");

  rt.block_on(async {
    let started = std::time::Instant::now();
    match session.auth_check().await {
      ProtocolOutcome::Ok(ok) => println!("[probe] auth_check = Ok({ok})  {:?}", started.elapsed()),
      other => println!("[probe] auth_check = {other:?}  {:?}", started.elapsed()),
    }

    let started = std::time::Instant::now();
    match session.status().await {
      ProtocolOutcome::Ok(st) => println!(
        "[probe] status = Ok quota={:?}/{:?} text={:?}  {:?}",
        st.quota_percent,
        st.quota_text,
        st.quota_detail.map(|d| d.plan_value),
        started.elapsed()
      ),
      other => println!("[probe] status = {other:?}  {:?}", started.elapsed()),
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let printer = tokio::spawn(async move {
      let mut n = 0usize;
      while let Some(d) = rx.recv().await {
        n += 1;
        if n <= 5 {
          println!(
            "[probe] delta[{n}] {:?}",
            d.chars().take(80).collect::<String>()
          );
        }
      }
      n
    });

    let started = std::time::Instant::now();
    let outcome = session.send("回复两个字：收到", None, Some(tx)).await;
    let deltas = printer.await.unwrap_or(0);
    println!(
      "[probe] send = {outcome:?}  deltas={deltas}  {:?}",
      started.elapsed()
    );
  });

  // 只做统计，不打印 cookie 内容。
  let _ = store.list_accounts();
}

/// 打印指定账号前几个会话的 `/chat/history` 原文，用来确认「异步视频消息」长什么样。
///   cargo test --test real_probe real_history_probe -- --ignored --nocapture
#[test]
#[ignore]
fn real_history_probe() {
  let dir = app_dir();
  let store =
    Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
  muse_manager_lib::net::egress::set_allow_direct(store.settings().allow_direct);
  let accounts = store.list_accounts().expect("list accounts");
  let account = accounts
    .iter()
    .find(|a| a.cookie_fingerprint.is_some())
    .expect("没有已登录的账号");
  let cookie = store
    .cookie(&account.id)
    .expect("read cookie")
    .expect("cookie empty");
  let proxy = account
    .proxy_url
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(|u| url::Url::parse(u).expect("proxy url"));
  let spec = match proxy.clone() {
    Some(p) => EgressSpec {
      proxy: Some(p),
      sticky: true,
      adapter: "probe",
    },
    None => EgressSpec::direct(),
  };
  let session = AccountSession::new(account.id.clone(), cookie.clone(), spec);
  let rt = tokio::runtime::Runtime::new().expect("runtime");
  rt.block_on(async {
    let page = session.sessions().await.expect("sessions");
    println!("[hist] 会话 {} 条", page.sessions.len());
    let client =
      muse_manager_lib::muse::http::build_protocol_http_client(proxy.as_ref(), 25).expect("client");
    for s in page.sessions.iter().take(3) {
      println!(
        "\n[hist] ===== {} | {} | updated={:?} =====",
        s.id, s.title, s.updated_at
      );
      match muse_manager_lib::muse::legacy::fetch_chat_history_raw(
        &client,
        &account.id,
        proxy.as_ref(),
        &cookie,
        &s.id,
        12,
      )
      .await
      {
        Ok(v) => {
          let txt = serde_json::to_string_pretty(&v).unwrap_or_default();
          println!("[hist] 原始长度 {} 字节", txt.len());
          let path = format!("/tmp/hist-{}.json", &s.id[..8]);
          let _ = std::fs::write(&path, &txt);
          println!("[hist] 已写入 {path}");
        }
        Err(e) => println!("[hist] 失败: {e}"),
      }
    }
  });
}

/// 直接从沙箱拉一个文件（视频成片只有这条路拿得到）。
///   cargo test --test real_probe real_fetch_file -- --ignored --nocapture
#[test]
#[ignore]
fn real_fetch_file() {
  let dir = app_dir();
  let store =
    Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
  muse_manager_lib::net::egress::set_allow_direct(store.settings().allow_direct);
  let accounts = store.list_accounts().expect("list accounts");
  let account = accounts
    .iter()
    .find(|a| a.cookie_fingerprint.is_some())
    .expect("没有已登录的账号");
  let cookie = store
    .cookie(&account.id)
    .expect("read cookie")
    .expect("cookie empty");
  let proxy = account
    .proxy_url
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(|u| url::Url::parse(u).expect("proxy url"));
  let path = std::env::var("PROBE_FILE").expect("PROBE_FILE");
  let rt = tokio::runtime::Runtime::new().expect("runtime");
  rt.block_on(async {
    let client =
      muse_manager_lib::muse::http::build_protocol_http_client(proxy.as_ref(), 25).expect("client");
    let started = std::time::Instant::now();
    match muse_manager_lib::muse::legacy::download_sandbox_file(
      &client,
      &account.id,
      proxy.as_ref(),
      &cookie,
      &path,
      80 * 1024 * 1024,
    )
    .await
    {
      Ok((bytes, mime)) => {
        println!(
          "[file] OK {} 字节 mime={:?} {:?}",
          bytes.len(),
          mime,
          started.elapsed()
        );
        let _ = std::fs::write("/tmp/muse-video.mp4", &bytes);
      }
      Err(e) => println!("[file] 失败: {e}  {:?}", started.elapsed()),
    }
  });
}

/// 端到端验证「补拉历史 → 落盘媒体 → 写库」这条链：
/// 用真实账号把指定会话的历史同步进本机库，再看库里是否出现带视频的消息。
///   PROBE_SESSION=67e0ad07-571f-4bd3-b865-84925dbe5904 \
///   cargo test --offline --test real_probe real_sync_probe -- --ignored --nocapture
#[test]
#[ignore]
fn real_sync_probe() {
  let dir = app_dir();
  let store =
    Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
  muse_manager_lib::net::egress::set_allow_direct(store.settings().allow_direct);
  let accounts = store.list_accounts().expect("list accounts");
  let account = accounts
    .iter()
    .find(|a| a.cookie_fingerprint.is_some())
    .expect("没有已登录的账号");
  let account_id = account.id.clone();
  let cookie = store
    .cookie(&account_id)
    .expect("read cookie")
    .expect("cookie empty");
  let proxy = account
    .proxy_url
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(|u| url::Url::parse(u).expect("proxy url"));
  let spec = match proxy.clone() {
    Some(p) => EgressSpec {
      proxy: Some(p),
      sticky: true,
      adapter: "probe",
    },
    None => EgressSpec::direct(),
  };
  let session = AccountSession::new(account_id.clone(), cookie, spec);
  let thread = std::env::var("PROBE_SESSION").expect("PROBE_SESSION");
  let rt = tokio::runtime::Runtime::new().expect("runtime");
  let msgs = rt
    .block_on(async { session.history(&thread, 40).await })
    .expect("history");
  println!("[sync] 上游消息 {} 条", msgs.len());
  let mut with_media = 0usize;
  for m in &msgs {
    let media = if m.media.is_empty() {
      Vec::new()
    } else {
      rt.block_on(async { session.persist_media(&dir, &m.media).await })
    };
    let kept: Vec<_> = media.iter().filter(|i| i.path.is_some()).cloned().collect();
    if !kept.is_empty() {
      with_media += 1;
      println!(
        "[sync] {} 媒体 {} 条: {:?}",
        &m.id[..m.id.len().min(8)],
        kept.len(),
        kept.iter().map(|i| i.path.clone()).collect::<Vec<_>>()
      );
    }
    if m.text.trim().is_empty() && kept.is_empty() {
      continue;
    }
    if m.created_at_ms <= 0 {
      continue;
    }
    let id = format!("up:{}", m.id);
    store
      .upsert_upstream_message(
        &id,
        &account_id,
        &thread,
        &m.role,
        &m.text,
        Some(&kept),
        Some(&m.widgets),
        m.created_at_ms,
      )
      .expect("upsert");
  }
  println!("[sync] 带媒体的消息 {with_media} 条");
  let after = store
    .list_messages(&account_id, &thread, 200)
    .expect("list");
  println!("[sync] 库里现在 {} 条", after.len());
  for m in after.iter().rev().take(6) {
    println!(
      "[sync] {} {} media={:?} {}",
      m.role,
      m.id,
      m.media.as_ref().map(|v| v.len()).unwrap_or(0),
      m.content.chars().take(30).collect::<String>()
    );
  }
}

/// 直接打上游 /approvals：看真实原始返回，判断「没弹」是上游没有还是解析/时机问题。
///   cargo test --offline --test real_probe real_approvals_probe -- --ignored --nocapture
#[test]
#[ignore]
fn real_approvals_probe() {
  let dir = app_dir();
  let store =
    Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
  muse_manager_lib::net::egress::set_allow_direct(store.settings().allow_direct);
  let accounts = store.list_accounts().expect("list accounts");
  let rt = tokio::runtime::Runtime::new().expect("runtime");
  for account in accounts.iter().filter(|a| a.cookie_fingerprint.is_some()) {
    let cookie = store.cookie(&account.id).expect("cookie").expect("empty");
    let proxy = account
      .proxy_url
      .as_deref()
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .map(|u| url::Url::parse(u).expect("proxy"));
    println!("\n[approvals] ===== 账号 {} =====", &account.id[..8]);
    let res = rt.block_on(muse_manager_lib::muse::approvals::fetch_pending(
      &account.id,
      proxy.as_ref(),
      &cookie,
    ));
    match res {
      Ok(list) => {
        println!("[approvals] 待审批 {} 条", list.len());
        for r in list {
          println!(
            "[approvals] id={} provider={:?} summary={:?} hint={:?}",
            r.approval_id, r.provider, r.summary, r.display_hint
          );
        }
      }
      Err(e) => println!("[approvals] 失败: {e}"),
    }
  }
}

/// 把上游 /api/session/list 原文落盘，用来判断有没有「群聊/多参与者」这种会话。
///   cargo test --offline --test real_probe real_sessions_probe -- --ignored --nocapture
#[test]
#[ignore]
fn real_sessions_probe() {
  let dir = app_dir();
  let store =
    Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
  muse_manager_lib::net::egress::set_allow_direct(store.settings().allow_direct);
  let accounts = store.list_accounts().expect("list accounts");
  let rt = tokio::runtime::Runtime::new().expect("runtime");
  for account in accounts.iter().filter(|a| a.cookie_fingerprint.is_some()) {
    let cookie = store.cookie(&account.id).expect("cookie").expect("empty");
    let proxy = account
      .proxy_url
      .as_deref()
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .map(|u| url::Url::parse(u).expect("proxy"));
    let sid = &account.id[..8];
    println!("\n[sessions] ===== 账号 {sid} =====");
    let res = rt.block_on(muse_manager_lib::muse::legacy::fetch_sessions_debug(
      &account.id,
      proxy.as_ref(),
      &cookie,
    ));
    match res {
      Ok(raw) => {
        let path = format!("/tmp/sessions-{sid}.json");
        std::fs::write(&path, &raw).expect("write");
        println!("[sessions] 原文 {} 字节 → {path}", raw.len());
        let rows = serde_json::from_str::<serde_json::Value>(&raw)
          .ok()
          .and_then(|v| {
            v.get("sessions")
              .or_else(|| v.get("data").and_then(|d| d.get("sessions")))
              .and_then(|s| s.as_array().cloned())
          })
          .unwrap_or_default();
        println!("[sessions] 会话 {} 条", rows.len());
        for row in rows.iter().take(6) {
          let keys: Vec<&str> = row
            .as_object()
            .map(|o| o.keys().map(String::as_str).collect())
            .unwrap_or_default();
          println!(
            "[sessions] title={:?} kind={:?}",
            row.get("title").and_then(|v| v.as_str()).unwrap_or(""),
            row.get("chat_kind").and_then(|v| v.as_str()).unwrap_or("?")
          );
          println!("[sessions]   keys={keys:?}");
        }
      }
      Err(e) => println!("[sessions] 失败: {e}"),
    }
  }
}

/// 试探审批端点：挨个打候选路径，打印状态与原文。
///   cargo test --offline --test real_probe real_approval_paths_probe -- --ignored --nocapture
#[test]
#[ignore]
fn real_approval_paths_probe() {
  let dir = app_dir();
  let store =
    Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
  muse_manager_lib::net::egress::set_allow_direct(store.settings().allow_direct);
  let accounts = store.list_accounts().expect("list accounts");
  let rt = tokio::runtime::Runtime::new().expect("runtime");
  for account in accounts.iter().filter(|a| a.cookie_fingerprint.is_some()) {
    let cookie = store.cookie(&account.id).expect("cookie").expect("empty");
    let proxy = account
      .proxy_url
      .as_deref()
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .map(|u| url::Url::parse(u).expect("proxy"));
    println!("\n[apath] ===== 账号 {} =====", &account.id[..8]);
    for path in [
      "/approvals",
      "/api/approvals",
      "/approvals?status=pending",
      "/approvals/pending",
      "/api/approvals?status=pending",
    ] {
      match rt.block_on(muse_manager_lib::muse::legacy::fetch_raw_path(
        &account.id,
        proxy.as_ref(),
        &cookie,
        path,
      )) {
        Ok((status, body)) => println!(
          "[apath] {path} → HTTP {status}\n{}\n",
          &body[..body.len().min(800)]
        ),
        Err(err) => println!("[apath] {path} → err {err}"),
      }
    }
  }
}

/// 把 /approvals 的第一条原文完整打出来（为了把字段映射对）。
#[test]
#[ignore]
fn real_approval_dump_probe() {
  let dir = app_dir();
  let store =
    Store::open(&dir.join("accounts.db"), &dir.join("secrets/field.key")).expect("open store");
  muse_manager_lib::net::egress::set_allow_direct(store.settings().allow_direct);
  let accounts = store.list_accounts().expect("list accounts");
  let rt = tokio::runtime::Runtime::new().expect("runtime");
  let account = accounts
    .iter()
    .find(|a| a.cookie_fingerprint.is_some())
    .expect("account");
  let cookie = store.cookie(&account.id).expect("cookie").expect("empty");
  let proxy = account
    .proxy_url
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(|u| url::Url::parse(u).expect("proxy"));
  let (status, body) = rt
    .block_on(muse_manager_lib::muse::legacy::fetch_raw_path(
      &account.id,
      proxy.as_ref(),
      &cookie,
      "/approvals",
    ))
    .expect("fetch");
  println!("[dump] HTTP {status}");
  std::fs::write("/tmp/approvals-raw.json", &body).expect("write");
  let val: serde_json::Value = serde_json::from_str(&body).expect("json");
  let first = val
    .get("result")
    .and_then(|r| r.get("pending"))
    .and_then(|p| p.as_array())
    .and_then(|a| a.first())
    .cloned();
  println!(
    "[dump] 第一条:\n{}",
    serde_json::to_string_pretty(&first).unwrap_or_default()
  );
}
