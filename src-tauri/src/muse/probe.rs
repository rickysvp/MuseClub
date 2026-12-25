//! 出口自证：从**这个账号自己的出口**请求一个公网 IP 回显。
//!
//! 用途只有一个：让侧栏能显示「这条账号此刻从哪个 IP 出去」。
//! 直连也要显示本机出口 IP，所以这里走 `build_fresh_protocol_http_client`：
//! 有代理就走代理，没有代理走本机（是否放行直连仍由 `net::egress::direct_allowed` 决定）。
//! 探测失败一律返回 `Err`，UI 显示 `—`，不猜、不缓存旧值。

use crate::muse::http::build_fresh_protocol_http_client;

/// 回显服务：纯文本 IP，返回体极小，不依赖 JSON 结构。
const ECHO_ENDPOINTS: [&str; 2] = ["https://api.ipify.org", "https://ifconfig.me/ip"];

fn looks_like_ip(text: &str) -> bool {
  let t = text.trim();
  if t.is_empty() || t.len() > 45 {
    return false;
  }
  t.chars()
    .all(|c| c.is_ascii_hexdigit() || c == '.' || c == ':')
}

/// 通过给定出口请求公网 IP。`proxy == None` 表示直连（走本机出口）。
pub async fn egress_ip(proxy_url: Option<&url::Url>) -> Result<String, String> {
  let client = build_fresh_protocol_http_client(proxy_url, 8)?;
  let mut last_err = String::from("探测失败");
  for endpoint in ECHO_ENDPOINTS {
    match client.get(endpoint).send().await {
      Ok(resp) => {
        if !resp.status().is_success() {
          last_err = format!("{endpoint} 返回 {}", resp.status().as_u16());
          continue;
        }
        match resp.text().await {
          Ok(body) if looks_like_ip(&body) => return Ok(body.trim().to_string()),
          Ok(body) => {
            last_err = format!(
              "回显内容不像 IP: {}",
              body.chars().take(40).collect::<String>()
            )
          }
          Err(err) => last_err = format!("读取回显失败: {err}"),
        }
      }
      Err(err) => last_err = crate::muse::http::format_reqwest_error(&err),
    }
  }
  Err(last_err)
}

#[cfg(test)]
mod tests {
  use super::looks_like_ip;

  #[test]
  fn accepts_v4_and_v6() {
    assert!(looks_like_ip("113.161.75.24"));
    assert!(looks_like_ip("2402:800:63a8::1"));
    assert!(looks_like_ip("113.161.75.24\n"));
  }

  #[test]
  fn rejects_html_and_empty() {
    assert!(!looks_like_ip(""));
    assert!(!looks_like_ip("<html>blocked</html>"));
  }
}
