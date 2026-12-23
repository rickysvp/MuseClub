# Task 0 交接笔记

## 1. 移植资产 `src-tauri/src/muse/legacy.rs` 到底改了什么

来源：`/Users/ricky/AICode/Agents/src-tauri/src/protocol_muse.rs`（6,428 行，唯一真相，**不要改那边**）。

拷贝后只做了下面 6 类改动。以后上游协议有更新、需要重新同步时，按这个清单重放一遍即可，
不需要重新理解整个文件：

| # | 改动 | 位置 | 为什么 |
|---|---|---|---|
| 1 | `use crate::protocol_client::{…}` / `crate::storage::{…}` 换成 `crate::muse::http` / `crate::muse::types` | 文件头 | 新工程没有「多 provider 通用层」，协议类型与 HTTP 客户端分家 |
| 2 | 删掉 `MUSE_ORIGIN` / `DEFAULT_MUSE_NOISE_WS` / `DEFAULT_MUSE_SUB_ACTION_ID` / `NOISE_PATTERN` 四个常量，改为从 `muse::endpoints` 引入 | 常量区 | 端点单一真相，上游改版只改一个文件 |
| 3 | 删掉 `MUSE_CREDS_CACHE` / `muse_creds_cache_key` / `CREDS_CACHE_TTL`，`get_cached_or_fetch_creds` 改走 `muse::creds` | 凭证缓存 | **修已知缺陷**：旧键是 `sha256(cookie+proxy)`，且失效时整表 `clear()` |
| 4 | `invalidate_account_caches` 只失效本账号 | 同上 | 旧实现「改 A 的 cookie → B~J 凭证全部失效」，账号越多越慢 |
| 5 | `connect_muse_noise` / `send_and_stream_reply(_with_auto_approve)` / `send_and_stream_reply_in_session` / `send_on_connected_muse` / `stream_muse_reply(_with_session)` / `try_recover_muse_reply_from_history` / `resolve_approval_and_resume(_in_session)` / `poll_and_decide_pending_approvals` 都加了 `account_uuid: &str` | 发送链路 | 缓存按账号分片的必然结果；新旧同名参数一律放在 `conn`/`client` 之后 |
| 6 | `sec-ch-ua` 改为引用 `endpoints::SEC_CH_UA`；`rand::random()` 换成 UUID 派生；`Sha256` 导入删除 | 局部 | 去掉未声明的依赖，头部指纹单点定义 |

另外三处**为了可测**做的小重构（行为不变，纯函数化）：

- `auth_check` 的响应判定抽成 `classify_auth_response(status, body)`
- 租约解析抽成 `GatewayLease` + `parse_gateway_lease(&Value)`
- `parse_muse_subscription_response` / `pb_get` 提升为 `pub(crate)`，供 fixture 测试调用

模块级 `#![allow(...)]` 关掉了 6 条上游遗留的样式类 lint
（`too_many_arguments`、`manual_div_ceil`、`new_without_default`、`question_mark`、
`trim_split_whitespace`、`useless_borrows_in_formatting`）。Task 1 裁剪时逐条修掉，
修完记得把这些 allow 一起删掉——留着就变成新的技术债。

## 2. 出口层怎么接真实供应商

`net/egress.rs` 里只有接口和一个占位实现，**没有写死任何一家**：

```rust
pub trait EgressAdapter: Send + Sync {
  fn id(&self) -> &'static str;
  fn resolve(&self, account: &EgressAccount) -> Result<EgressSpec, EgressError>;
}
```

接入新供应商 = 写一个新实现：

1. `resolve` 里按账号生成/查询**固定出口**（供应商侧的 `session_id` / `sticky` 概念），
   返回 `EgressSpec { proxy, sticky: true, adapter }`。
2. 该供应商常见的失败（掉线、认证失败、余额不足）映射到 `EgressError::Unreachable`，
   让上层把账号置 `paused`——**不要**在这层做「失败就直连」。
3. 在 `lib.rs` 的 `Registry::new` 处替换 `Arc::new(DirectUrlAdapter)` 即可，其余代码不动。

登录（Task 4）必须走同一条出口：先 `adapter.resolve`，再用该 `proxy` 开登录窗口，
否则「登录用家庭 IP、使用用代理」本身就是最强的关联信号。

## 3. Task 0 已知的技术债（按优先级）

1. `ChatService::new` 用构造时的 `global_concurrency` 定 `Semaphore` 容量；
   设置改动要重启才生效。Task 2 改成可 resize（`Semaphore::add_permits`）。
2. 一次性登录窗口还没做（Task 4）；现在导入 cookie 只能靠手贴 / CSV。
3. 媒体附件走 `http::fetch_media_as_data_url` 的简化版（单跳、不跟重定向、不做 DNS 固定）。
   Task 3 若需要内联图片再加固。
4. 没有结构化日志（`tauri-plugin-log`）；现在只有 `eprintln!`。日志里 cookie 已脱敏
   （`session::redact_secret`，只留前 6 位）。
5. `export` 只导元数据，不含 cookie/代理密码——真备份要等 Task 2 的加密备份格式。

## 4. 验收命令（本地复跑）

```bash
cd /Users/ricky/AICode/muse-manager
npm run build                                   # tsc + vite
cd src-tauri
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

期望：0 error / 0 warning / 34 tests passed。
