//! 上游端点的唯一真相。
//!
//! 规则：任何 URL / 常量只在这里出现一次。上游改版时只改这个文件；
//! 其余模块一律 `use crate::muse::endpoints::*`，禁止就地硬编码。

/// Muse 站点根。
pub const MUSE_ORIGIN: &str = "https://muse.ai";

/// Noise WebSocket 网关（`fetch_gateway_creds` 会返回更精确的地址，这里只是兜底）。
pub const DEFAULT_MUSE_NOISE_WS: &str = "wss://hatch.metaaivm.com/v1/noise";

/// 订阅额度接口的 server action id（HTML 里扫出来的兜底值）。
pub const DEFAULT_MUSE_SUB_ACTION_ID: &str = "40e0249eeae158685b6a8d0c3b203f53dd4f2c7d63";

/// Noise 握手模式串。
pub const NOISE_PATTERN: &str = "Noise_XX_25519_AESGCM_SHA256";

/// 登录态校验路径（返回 200=有效 / 401=需重登）。
pub const AUTH_CHECK_PATH: &str = "/api/auth/check";
pub const HATCH_WAKE_PATH: &str = "/api/hatch/vm/wake";

/// 登录态与 HTTP 头的指纹必须同版本、同来源。
///
/// 注意：`CHROME_MAJOR` 与 `CHROME_UA` / `SEC_CH_UA` 是**同一件事的三个副本**，
/// 改动必须一起改（Task 1 用真实浏览器版本校准，见 README 待办）。
pub const CHROME_MAJOR: u32 = 136;

pub const CHROME_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";

pub const SEC_CH_UA: &str =
  "\"Chromium\";v=\"136\", \"Google Chrome\";v=\"136\", \"Not.A/Brand\";v=\"99\"";
