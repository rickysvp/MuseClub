//! 出口层：1 账号 1 出口；直连只在显式放行时可用。
//!
//! 这一层是风控里的第一条（强信号：出口 IP 是否稳定、是否与登录时一致），
//! 所以策略写在代码里，而不是散落在各处的 `if let Some(proxy)`：
//!
//! 1. 账号没填代理 → 看「直连放行」开关：放行则走直连（`adapter = "direct"`，
//!    UI 会持续显示红色警告），不放行则 `Policy` 错误，调用方把账号置 `paused`。
//! 2. 配了代理但隧道建不起来 → 直接报错，**不降级直连**（这条没有开关）。
//! 3. 直连放行的两个来源：`MUSE_ALLOW_DIRECT=1`（临时、最高优先级）与
//!    持久化设置 `allow_direct`（debug 构建默认开、release 构建默认关）。
//!
//! 代理服务商尚未确定：这里只定义可替换的 `EgressAdapter` 接口 + 一个
//! 「直接使用账号里填的代理 URL」的占位实现，不写死任何一家的 API / 参数名。

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::Url;

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(12);
const MAX_HANDSHAKE_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EgressError {
  /// 账号没有配置出口：按策略禁止发送。
  NotConfigured,
  /// 代理 URL 解析不了 / 协议不支持。
  Invalid(String),
  /// 建连失败（代理挂了、认证失败、目标不可达）。
  Unreachable(String),
  /// 策略性拒绝（例如 fail-closed 下试图直连）。
  Policy(String),
}

impl std::fmt::Display for EgressError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::NotConfigured => write!(f, "账号未配置出口代理（且直连未放行），已按策略拒绝发送"),
      Self::Invalid(m) => write!(f, "出口配置无效: {m}"),
      Self::Unreachable(m) => write!(f, "出口不可用: {m}"),
      Self::Policy(m) => write!(f, "出口策略拒绝: {m}"),
    }
  }
}

impl std::error::Error for EgressError {}

/// 账号侧输入。`session_tag` 留给「按账号固定 session」的适配器使用（占位实现不看它）。
#[derive(Debug, Clone)]
pub struct EgressAccount {
  pub account_id: String,
  pub proxy_url: Option<String>,
  pub session_tag: Option<String>,
}

/// 解析结果：一条可用的、长期固定的出口。
///
/// `proxy == None` 表示直连（只可能来自「直连放行」路径，`adapter == "direct"`）。
#[derive(Debug, Clone)]
pub struct EgressSpec {
  pub proxy: Option<Url>,
  pub sticky: bool,
  pub adapter: &'static str,
}

impl EgressSpec {
  /// 直连：不做任何隧道，调用方要自己保证这是被显式放行的。
  pub fn direct() -> Self {
    Self {
      proxy: None,
      sticky: false,
      adapter: "direct",
    }
  }

  pub fn is_direct(&self) -> bool {
    self.proxy.is_none()
  }
}

/// 可替换的出口适配器。换供应商 = 实现一个新 adapter，其余代码不动。
pub trait EgressAdapter: Send + Sync {
  fn id(&self) -> &'static str;

  /// 把账号配置解析成一条出口。必须保证同账号多次调用解析到同一出口（sticky）。
  fn resolve(&self, account: &EgressAccount) -> Result<EgressSpec, EgressError>;
}

/// 占位实现：账号里填什么代理 URL 就用什么。
///
/// 它不做任何供应商侧绑定 —— 也就是说「sticky」完全依赖用户填的是固定出口的代理。
/// 接入真实供应商时，换成会注入 session/affinity 参数的 adapter 即可。
#[derive(Debug, Default, Clone, Copy)]
pub struct DirectUrlAdapter;

impl EgressAdapter for DirectUrlAdapter {
  fn id(&self) -> &'static str {
    "direct-url"
  }

  fn resolve(&self, account: &EgressAccount) -> Result<EgressSpec, EgressError> {
    let raw = account
      .proxy_url
      .as_deref()
      .map(str::trim)
      .filter(|s| !s.is_empty());
    let Some(raw) = raw else {
      return direct_spec_if_allowed(direct_allowed());
    };
    let proxy = normalize_proxy_url(raw)?;
    Ok(EgressSpec {
      proxy: Some(proxy),
      sticky: true,
      adapter: self.id(),
    })
  }
}

/// 直连策略的纯判定。`None` = 允许，`Some(原因)` = 拒绝。
///
/// 抽成纯函数是为了可测：测试不再需要改进程环境变量（那是并行测试里的数据竞争）。
pub(crate) fn direct_denied_reason(allow_direct: bool) -> Option<String> {
  if allow_direct {
    None
  } else {
    Some(EgressError::Policy("未配置出口代理，禁止直连".into()).to_string())
  }
}

/// 无出口时是否允许直连的纯判定（`Err` = 按 fail-closed 拒绝）。
pub(crate) fn direct_spec_if_allowed(allow_direct: bool) -> Result<EgressSpec, EgressError> {
  match direct_denied_reason(allow_direct) {
    None => Ok(EgressSpec::direct()),
    Some(_) => Err(EgressError::NotConfigured),
  }
}

static ALLOW_DIRECT: AtomicBool = AtomicBool::new(false);

/// 由启动流程 / 设置页写入的「直连放行」。环境变量优先级高于它。
pub fn set_allow_direct(allow: bool) {
  ALLOW_DIRECT.store(allow, Ordering::Relaxed);
}

pub fn allow_direct_setting() -> bool {
  ALLOW_DIRECT.load(Ordering::Relaxed)
}

enum DirectSource {
  Env(bool),
  Setting,
}

fn direct_source() -> DirectSource {
  match std::env::var("MUSE_ALLOW_DIRECT") {
    Ok(v) if v == "1" || v.eq_ignore_ascii_case("true") => DirectSource::Env(true),
    Ok(v) if v == "0" || v.eq_ignore_ascii_case("false") => DirectSource::Env(false),
    _ => DirectSource::Setting,
  }
}

/// 是否允许直连。`MUSE_ALLOW_DIRECT` 一旦设置就压过设置项（方便临时开关）。
pub fn direct_allowed() -> bool {
  static WARNED: AtomicU8 = AtomicU8::new(0);
  let on = match direct_source() {
    DirectSource::Env(v) => v,
    DirectSource::Setting => ALLOW_DIRECT.load(Ordering::Relaxed),
  };
  if on && WARNED.swap(1, Ordering::Relaxed) == 0 {
    eprintln!("[egress] 警告：直连已放行（未配置出口的账号会直接打上游），仅适用于本地自测");
  }
  on
}

fn normalize_proxy_url(raw: &str) -> Result<Url, EgressError> {
  let url = Url::parse(raw).map_err(|e| EgressError::Invalid(format!("{raw}: {e}")))?;
  match url.scheme() {
    "socks5" | "socks5h" | "http" | "https" => {
      if url.host_str().is_none() {
        return Err(EgressError::Invalid(format!("{raw}: 缺少主机名")));
      }
      Ok(url)
    }
    other => Err(EgressError::Invalid(format!(
      "不支持的代理协议 {other}（只支持 socks5/socks5h/http/https）"
    ))),
  }
}

fn proxy_credentials(url: &Url) -> Option<(String, String)> {
  let user = url.username();
  if user.is_empty() {
    return None;
  }
  Some((
    user.to_string(),
    url.password().unwrap_or_default().to_string(),
  ))
}

fn host_port(url: &Url) -> Result<(String, u16), EgressError> {
  let host = url
    .host_str()
    .ok_or_else(|| EgressError::Invalid("代理缺少主机名".into()))?
    .to_string();
  let port = url
    .port_or_known_default()
    .ok_or_else(|| EgressError::Invalid("代理缺少端口".into()))?;
  Ok((host, port))
}

async fn tcp_to_proxy(url: &Url) -> Result<TcpStream, EgressError> {
  let (host, port) = host_port(url)?;
  let addr = format!("{host}:{port}");
  let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
    .await
    .map_err(|_| EgressError::Unreachable(format!("连接代理 {addr} 超时")))?
    .map_err(|e| EgressError::Unreachable(format!("连接代理 {addr} 失败: {e}")))?;
  let _ = stream.set_nodelay(true);
  Ok(stream)
}

/// 通过出口建立一条到 `host:port` 的原始 TCP（WebSocket 用）。
///
/// `proxy == None` 时只有 `direct_allowed()` 才放行，否则一律 `Policy` 错误 ——
/// 这是 fail-closed 的唯一实现点，日志里可以断言「0 次直连尝试」。
pub async fn connect_proxied_tcp(
  proxy: Option<&Url>,
  target_host: &str,
  target_port: u16,
) -> Result<TcpStream, String> {
  let clean_host = target_host.trim_matches(['[', ']']);
  let Some(url) = proxy else {
    if let Some(reason) = direct_denied_reason(direct_allowed()) {
      return Err(reason);
    }
    let addr = format!("{clean_host}:{target_port}");
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
      .await
      .map_err(|_| format!("直连 {addr} 超时"))?
      .map_err(|e| format!("直连 {addr} 失败: {e}"))?;
    let _ = stream.set_nodelay(true);
    return Ok(stream);
  };

  match url.scheme() {
    "socks5" | "socks5h" => socks5_connect(url, clean_host, target_port).await,
    "http" | "https" => http_connect_tunnel(url, clean_host, target_port).await,
    other => Err(EgressError::Invalid(format!("不支持的代理协议 {other}")).to_string()),
  }
}

async fn socks5_connect(url: &Url, host: &str, port: u16) -> Result<TcpStream, String> {
  let mut stream = tcp_to_proxy(url).await.map_err(|e| e.to_string())?;
  let creds = proxy_credentials(url);

  // greeting：支持的方法集合
  let methods: &[u8] = if creds.is_some() {
    &[0x00, 0x02]
  } else {
    &[0x00]
  };
  let mut greet = vec![0x05, methods.len() as u8];
  greet.extend_from_slice(methods);
  stream
    .write_all(&greet)
    .await
    .map_err(|e| format!("SOCKS5 问候失败: {e}"))?;

  let mut head = [0u8; 2];
  stream
    .read_exact(&mut head)
    .await
    .map_err(|e| format!("SOCKS5 问候响应失败: {e}"))?;
  if head[0] != 0x05 {
    return Err(format!("SOCKS5 版本不符: {}", head[0]));
  }
  match head[1] {
    0x00 => {}
    0x02 => {
      let (user, pass) = creds.ok_or_else(|| "代理要求认证但未配置账号密码".to_string())?;
      if user.len() > 255 || pass.len() > 255 {
        return Err("SOCKS5 用户名或密码过长".to_string());
      }
      let mut auth = vec![0x01, user.len() as u8];
      auth.extend_from_slice(user.as_bytes());
      auth.push(pass.len() as u8);
      auth.extend_from_slice(pass.as_bytes());
      stream
        .write_all(&auth)
        .await
        .map_err(|e| format!("SOCKS5 认证发送失败: {e}"))?;
      let mut resp = [0u8; 2];
      stream
        .read_exact(&mut resp)
        .await
        .map_err(|e| format!("SOCKS5 认证响应失败: {e}"))?;
      if resp[1] != 0x00 {
        return Err("SOCKS5 认证被拒绝（检查代理用户名/密码）".to_string());
      }
    }
    0xff => return Err("SOCKS5 代理不接受任何认证方式".to_string()),
    other => return Err(format!("SOCKS5 未预期的认证方式: {other}")),
  }

  // CONNECT：域名交给代理解析（socks5h 语义，本地不泄漏 DNS）
  let host_bytes = host.as_bytes();
  if host_bytes.len() > 255 {
    return Err("目标主机名过长".to_string());
  }
  let mut req = vec![0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8];
  req.extend_from_slice(host_bytes);
  req.extend_from_slice(&port.to_be_bytes());
  stream
    .write_all(&req)
    .await
    .map_err(|e| format!("SOCKS5 CONNECT 发送失败: {e}"))?;

  let mut reply = [0u8; 4];
  stream
    .read_exact(&mut reply)
    .await
    .map_err(|e| format!("SOCKS5 CONNECT 响应失败: {e}"))?;
  if reply[1] != 0x00 {
    return Err(format!(
      "SOCKS5 代理拒绝连接 {host}:{port}（code {}）",
      reply[1]
    ));
  }
  // 吃掉绑定地址
  match reply[3] {
    0x01 => {
      let mut skip = [0u8; 4 + 2];
      stream
        .read_exact(&mut skip)
        .await
        .map_err(|e| format!("SOCKS5 读取绑定 IPv4 失败: {e}"))?;
    }
    0x03 => {
      let mut len = [0u8; 1];
      stream
        .read_exact(&mut len)
        .await
        .map_err(|e| format!("SOCKS5 读取域名长度失败: {e}"))?;
      let mut skip = vec![0u8; len[0] as usize + 2];
      stream
        .read_exact(&mut skip)
        .await
        .map_err(|e| format!("SOCKS5 读取绑定域名失败: {e}"))?;
    }
    0x04 => {
      let mut skip = [0u8; 16 + 2];
      stream
        .read_exact(&mut skip)
        .await
        .map_err(|e| format!("SOCKS5 读取绑定 IPv6 失败: {e}"))?;
    }
    other => return Err(format!("SOCKS5 未知地址类型: {other}")),
  }
  Ok(stream)
}

async fn http_connect_tunnel(url: &Url, host: &str, port: u16) -> Result<TcpStream, String> {
  let mut stream = tcp_to_proxy(url).await.map_err(|e| e.to_string())?;
  let authority = format!("{host}:{port}");
  let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
  if let Some((user, pass)) = proxy_credentials(url) {
    use base64::Engine as _;
    let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
    req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
  }
  req.push_str("\r\n");
  stream
    .write_all(req.as_bytes())
    .await
    .map_err(|e| format!("发送 CONNECT 失败: {e}"))?;

  let (head, _) = read_http_head(&mut stream).await?;
  let head_text = String::from_utf8_lossy(&head);
  let status_line = head_text.lines().next().unwrap_or_default().to_string();
  let code = status_line
    .split_whitespace()
    .nth(1)
    .and_then(|s| s.parse::<u16>().ok())
    .unwrap_or(0);
  if !(200..300).contains(&code) {
    return Err(format!("代理拒绝隧道: {status_line}"));
  }
  Ok(stream)
}

async fn read_http_head(stream: &mut TcpStream) -> Result<(Vec<u8>, usize), String> {
  let mut buf = Vec::with_capacity(512);
  let mut byte = [0u8; 1];
  while buf.len() < MAX_HANDSHAKE_BYTES {
    let n = stream
      .read(&mut byte)
      .await
      .map_err(|e| format!("读取代理响应失败: {e}"))?;
    if n == 0 {
      return Err("代理提前关闭连接".to_string());
    }
    buf.push(byte[0]);
    if buf.ends_with(b"\r\n\r\n") {
      let len = buf.len();
      return Ok((buf, len));
    }
  }
  Err("代理响应头过大".to_string())
}

/// 出口健康检查：只验证「能不能连上代理」，不触碰上游。
pub async fn probe(proxy: &Url) -> Result<(), EgressError> {
  let _ = tcp_to_proxy(proxy).await?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn empty_proxy_resolves_to_direct_only_when_allowed() {
    // 纯判定：不放行 = NotConfigured（fail-closed），放行 = 直连 spec。
    assert_eq!(
      direct_spec_if_allowed(false).unwrap_err(),
      EgressError::NotConfigured
    );
    let direct = direct_spec_if_allowed(true).unwrap();
    assert!(direct.is_direct());
    assert_eq!(direct.adapter, "direct");
    assert!(!direct.sticky);
  }

  #[test]
  fn adapter_never_falls_back_to_direct_when_a_proxy_is_configured() {
    // 配了代理但代理 URL 非法 → 报错，不会「悄悄改成直连」。
    let adapter = DirectUrlAdapter;
    let err = adapter
      .resolve(&EgressAccount {
        account_id: "a".into(),
        proxy_url: Some("socks5://".into()),
        session_tag: None,
      })
      .unwrap_err();
    assert!(matches!(err, EgressError::Invalid(_)), "got {err:?}");
  }

  #[test]
  fn resolve_accepts_supported_schemes() {
    let adapter = DirectUrlAdapter;
    for raw in [
      "socks5h://u:p@127.0.0.1:1080",
      "socks5://127.0.0.1:1080",
      "http://127.0.0.1:8080",
      "https://proxy.example.com:443",
    ] {
      let spec = adapter
        .resolve(&EgressAccount {
          account_id: "a".into(),
          proxy_url: Some(raw.into()),
          session_tag: None,
        })
        .unwrap();
      assert!(spec.sticky);
      assert_eq!(spec.adapter, "direct-url");
      assert!(spec.proxy.is_some());
    }
  }

  #[test]
  fn resolve_rejects_unknown_scheme() {
    let adapter = DirectUrlAdapter;
    let err = adapter
      .resolve(&EgressAccount {
        account_id: "a".into(),
        proxy_url: Some("ftp://127.0.0.1:21".into()),
        session_tag: None,
      })
      .unwrap_err();
    assert!(matches!(err, EgressError::Invalid(_)));
  }

  /// 默认策略下，无出口 = 拒绝直连（fail-closed）。纯判定，不碰环境变量。
  #[test]
  fn direct_is_denied_unless_explicitly_allowed() {
    let denied = direct_denied_reason(false).expect("默认必须拒绝");
    assert!(denied.contains("禁止直连"), "unexpected: {denied}");
    assert!(direct_denied_reason(true).is_none(), "显式放行时不应再拒绝");
  }

  /// 真实调用路径也要拒绝：没有出口时连 TCP 都不该尝试。
  #[tokio::test]
  async fn connect_without_proxy_errors_when_direct_is_off() {
    if direct_allowed() {
      // 开发者自己开了开发开关时跳过，避免「本机特有环境」造成假失败。
      return;
    }
    let err = connect_proxied_tcp(None, "example.com", 443)
      .await
      .unwrap_err();
    assert!(err.contains("禁止直连"), "unexpected: {err}");
  }
}
