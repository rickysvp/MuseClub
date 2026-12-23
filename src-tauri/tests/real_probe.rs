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
