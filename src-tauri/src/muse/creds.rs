//! 账号级凭证缓存。
//!
//! 旧实现的缓存键是 `sha256(cookie + proxy)`，并且失效时整表 `clear()`。
//! 两个后果都在多账号下放大：改一个账号就打断其他账号的热缓存；同一 cookie
//! 建两个条目会共享凭证。这里改成按 `account_id` 分片，失效只删自己那一格。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::legacy::MuseGatewayCreds;

const CREDS_TTL: Duration = Duration::from_secs(240);
const MAX_ENTRIES: usize = 64;

struct Entry {
  creds: MuseGatewayCreds,
  expires_at: Instant,
}

fn cache() -> &'static Mutex<HashMap<String, Entry>> {
  static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
  CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key(account_id: &str) -> String {
  account_id.trim().to_ascii_lowercase()
}

/// 命中且未过期才返回。
pub fn get(account_id: &str) -> Option<MuseGatewayCreds> {
  let k = key(account_id);
  if k.is_empty() {
    return None;
  }
  let mut guard = match cache().lock() {
    Ok(g) => g,
    Err(poisoned) => poisoned.into_inner(),
  };
  match guard.get(&k) {
    Some(entry) if Instant::now() < entry.expires_at => Some(entry.creds.clone()),
    Some(_) => {
      guard.remove(&k);
      None
    }
    None => None,
  }
}

pub fn put(account_id: &str, creds: MuseGatewayCreds) {
  let k = key(account_id);
  if k.is_empty() {
    return;
  }
  let mut guard = match cache().lock() {
    Ok(g) => g,
    Err(poisoned) => poisoned.into_inner(),
  };
  if guard.len() >= MAX_ENTRIES && !guard.contains_key(&k) {
    // 只淘汰过期的；都新鲜就不塞了，避免误伤正在用的账号。
    guard.retain(|_, entry| Instant::now() < entry.expires_at);
  }
  guard.insert(
    k,
    Entry {
      creds,
      expires_at: Instant::now() + CREDS_TTL,
    },
  );
}

/// 只失效这一个账号。
pub fn invalidate(account_id: &str) {
  let k = key(account_id);
  if k.is_empty() {
    return;
  }
  let mut guard = match cache().lock() {
    Ok(g) => g,
    Err(poisoned) => poisoned.into_inner(),
  };
  guard.remove(&k);
}

#[cfg(test)]
pub fn clear_all() {
  if let Ok(mut guard) = cache().lock() {
    guard.clear();
  }
}

#[cfg(test)]
pub fn len() -> usize {
  cache().lock().map(|g| g.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
  use super::*;

  /// 缓存是进程级静态量，测试默认并行跑：两个用例互相 clear_all() 会踩。
  /// 用一把进程内锁把它们串起来（只影响测试，不进生产路径）。
  fn solo() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK
      .get_or_init(|| Mutex::new(()))
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
  }

  fn sample(token: &str) -> MuseGatewayCreds {
    MuseGatewayCreds {
      vm_id: "vm".into(),
      gateway_url: "wss://example.invalid/v1/noise".into(),
      auth_token: token.into(),
      notary_token: None,
    }
  }

  #[test]
  fn invalidate_is_scoped_to_one_account() {
    let _guard = solo();
    clear_all();
    put("acc-a", sample("token-a"));
    put("acc-b", sample("token-b"));

    invalidate("acc-a");

    assert!(get("acc-a").is_none(), "被失效的账号必须重新拉取");
    assert_eq!(get("acc-b").map(|c| c.auth_token), Some("token-b".into()));
    clear_all();
  }

  #[test]
  fn cache_key_is_case_insensitive() {
    let _guard = solo();
    clear_all();
    put("ACC-C", sample("token-c"));
    assert!(get("acc-c").is_some());
    clear_all();
  }
}
