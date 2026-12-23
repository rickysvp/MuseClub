# Muse Manager

只服务 **Muse** 一个 provider 的 macOS 多账号桌面端：2~10 个账号集中管理、快速切换、
独立会话历史、额度可视、每账号独立出口。

它由「叠号」（`/Users/ricky/AICode/Agents`，15 万行）里已经验证过的协议层移植而来，
外壳全部重写。**那个仓库不动**，本仓库独立演进。

---

## 当前进度：Task 0 完成（v0.0.1）

Task 0 的五个动作全部落地，且都跑过：

| 动作 | 结果 |
|---|---|
| 建仓库 + Tauri 骨架 + 删示例代码 | `npm run tauri dev` 出空窗口（已实跑，日志 `[boot] data_dir=…`） |
| 13 个依赖 + `rustfmt.toml` + clippy 零警告 | `cargo clippy --all-targets -- -D warnings` 通过 |
| 移植协议层（先保住 `auth_check` / `fetch_account_status`） | `muse/legacy.rs` 已编过，`invalidate_account_caches` 的全表清除已修 |
| 5 条线格式帧存 `tests/fixtures/` + golden test | 5 条 fixture、7 个契约测试，`cargo test` 34 通过 |
| CI：`typecheck + clippy + test` | `.github/workflows/ci.yml`，另加代码预算守卫 |

已验证的事实（不是估的）：

- `cargo test` → **34 passed**（协议移植 10 + fixture 契约 7 + 存储/加密 6 + HTTP/出口 9 + 凭证缓存 2），连跑 5 次全绿（无环境变量竞态）
- `cargo clippy --all-targets -- -D warnings` → 0 warning
- `npm run build` → tsc 0 error，产物体积 `js 8.59 kB / css 4.46 kB`
- 首次启动自动建库：`~/Library/Application Support/com.rickylau.musemanager/accounts.db`，
  `PRAGMA user_version = 1`，三张表齐全；`secrets/field.key` 权限 `0600`

**还没验证的**（必须实测，见下文「未验证清单」）：真实账号收发、多账号同 IP 并发、
真实协议帧、包体/内存/冷启动。

---

## 快速开始

```bash
cd /Users/ricky/AICode/muse-manager
npm install
npm run tauri dev      # 开发（窗口 + vite 热更新）
npm run build          # 前端 typecheck + 打包
cd src-tauri && cargo test && cargo clippy --all-targets -- -D warnings
```

要求：Node ≥ 22、Rust ≥ 1.85、macOS ≥ 13。

---

## 非目标（写进 README 防止范围蔓延）

以下功能**不做**，加了就等于放弃「7,500 行 / 14MB / 120MB」这条线：

- 群聊 / 多 agent 编排 / 任务委托
- MCP、电脑操作（截图、键鼠）、笔记、文档解析、PDF 抽取
- 云同步服务、自建 relay、sing-box
- 其他 provider（cue / hark / dot / xiaodou / grok / instinct / custom）
- 移动端、Windows / Linux
- 设备指纹伪造、验证码破解、批量注册、封号后自动换 IP 重登

---

## 架构

```
┌──────────── 单窗口 WebView（TS ≈ 930 行）────────────┐
│ 左：账号列表（状态灯/额度）   右：聊天（流式追加）      │
└──────────────────────┬───────────────────────────────┘
                       │ 12 个 IPC 命令 + 3 个事件
┌──────────────────────▼───────────────────────────────┐
│ core                                                  │
│  Registry   账号 CRUD + 状态刷新（出口解析在这里把关）  │
│  Scheduler  单 tick 1s，每 30s 扫一次「谁该刷新」       │
│  ChatService 一条消息 = 一个可 cancel 的 turn          │
│  Store      SQLite WAL，cookie AES-256-GCM 字段级加密  │
├───────────────────────────────────────────────────────┤
│ net::egress   1 账号 1 出口，fail-closed，禁直连回退    │
│ muse::legacy  从「叠号」移植的 Noise / 上传 / 事件流    │
│ muse::http    出口必填的 HTTP 客户端（不读系统代理）    │
└───────────────────────────────────────────────────────┘
```

目录：

```
src/                     前端（vanilla TS + 单文件 CSS，零框架）
  api.ts                 IPC 封装与类型（命令面唯一出口）
  state.ts main.ts       列表/聊天渲染、流式增量追加
src-tauri/src/
  muse/endpoints.rs      上游常量唯一真相（改版只改这里）
  muse/legacy.rs         移植资产（Noise、分片上传、事件流）
  muse/http.rs           协议 HTTP 客户端（fail-closed）
  muse/creds.rs          账号级网关凭证缓存
  muse/session.rs        一个账号 = 出口 + cookie + 串行锁
  net/egress.rs          EgressAdapter 接口 + 占位实现 + SOCKS5h/CONNECT
  store/{db,crypto}.rs   3 张表、迁移、字段级加密
  core/{registry,scheduler,chat}.rs
  commands.rs lib.rs     12 个命令、事件、窗口
src-tauri/tests/fixtures/ 5 条线格式帧
```

---

## 关键设计决策

1. **无 WebView 常驻**：账号 = 一行 SQLite + 一个加密 cookie + 按需建立的 WS。
   登录窗口是一次性的（Task 4），读完 cookie 立即销毁。
2. **不做连接池**：按轮建连 + 同账号串行锁。握手占一轮对话 1~5%，池会引入
   状态机、空闲回收、代理切换失效三类 bug。只有实测建连 > 600ms 才引入。
3. **单定时器**：一个 1s tick 驱动额度刷新/重连/超时，不是「每账号一个 timer」。
4. **命令面 12 个**：`account_list / add / remove / update / import_cookies /
   status_refresh / chat_send / chat_history / chat_cancel / settings_get /
   settings_set / export`；事件 3 个：`chat_delta / chat_done / account_status`。
5. **出口必填、fail-closed**：`Account.proxy` 是必填项。代理解析不出来 → 账号不可发送，
   且**不降级直连**。唯一例外是 `MUSE_ALLOW_DIRECT=1`（开发自测，启动时打警告）。
6. **凭证缓存按 `account_id` 分片**：旧的 `sha256(cookie+proxy)` + 整表 `clear()`
   已修（`muse/creds.rs` + `legacy.rs::invalidate_account_caches`）。
7. **上游常量单一真相**：`MUSE_ORIGIN`、`DEFAULT_MUSE_NOISE_WS`、
   `DEFAULT_MUSE_SUB_ACTION_ID`、Noise 模式串、UA/`sec-ch-ua` 全部收进
   `muse/endpoints.rs`，上游改版只改一个文件。

---

## 与方案的偏差（都是有意为之，别默默改回去）

| 偏差 | 原因 |
|---|---|
| 依赖 13 个而非 12 个：多了 `futures-util` | 移植的 Noise 代码直接用 `SinkExt/StreamExt`，去掉它就得改写移植代码，得不偿失 |
| 多了 `aes-gcm` | 方案要求 AES-256-GCM 字段级加密，但依赖清单里没列加密库，属方案自身遗漏 |
| 密钥先落文件（0600）而非 Keychain | Task 0 要能跑；Task 2 换 Keychain 只改 `crypto::KeyMaterial` 一处，密文格式不变 |
| UA / `sec-ch-ua` 仍是 Chrome 136 | 不拿没验证的版本号去「升级指纹」——版本必须与真实浏览器/TLS 栈一致。集中定义，Task 1 校准 |
| `legacy.rs` 模块级关掉 6 条样式类 clippy lint | 上游遗留风格；Task 1 裁剪时逐条修掉，功能类 lint 仍开启 |
| 未加 ESLint | Task 0 的 CI 门槛是 `typecheck + clippy + test`；ESLint 两条规则随 Task 5 一起上，避免现在加依赖 |

---

## 数据模型

```sql
accounts(id, alias, cookie_enc BLOB, proxy_url, auth_state,
         quota_used, quota_total, quota_reset_at, last_checked_at, created_at)
messages(id, account_id, thread_id, role, content, created_at)   -- idx_msg(account_id, thread_id, created_at)
settings(key, value)
PRAGMA journal_mode=WAL; synchronous=NORMAL; user_version=1
```

- cookie 只以密文 BLOB 落库；测试断言密文里搜不到明文标记。
- 迁移用 `user_version` + 每版本一个小函数，不做整行 JSON blob。

---

## 测试与 fixture

`src-tauri/tests/fixtures/` 里 5 条帧，对应 5 类必须稳定的契约：

| fixture | 断言什么 |
|---|---|
| `auth_check_ok.json` | 200 + `{ok:true}` → `Ok(true)` |
| `auth_check_expired.json` | 401 → `NeedsAuth` |
| `subscription_rsc.json` | RSC 文本 → 额度百分比 / 套餐名 / 加购额度 |
| `noise_chunk_subscribe.json` | 明文 chunk 帧 → 解出 `POST /chat/subscribe` 与 body |
| `gateway_lease.json` | lease 响应 → vm_id + `wss://…/v1/noise` |

⚠️ **这 5 条现在是 `captured: false`（按代码结构合成，因为手上没有可用账号录制）。**
Task 1 必须用真实账号重录、把 `captured` 改成 `true`：只有真实帧才能证明协议没变。
格式不用改，只替换 `wire` 里的值。

---

## 未验证清单（Task 0 无法证明的事）

| 项 | 为什么要紧 | 什么时候验 |
|---|---|---|
| A1：同账号同 IP 并发 3 条 WS | 决定 `max_concurrent_sends` 取 1 还是 2 | Task 1 前，用现有 1 个账号 |
| A2：5 分钟 20 条是否限流 | 决定节流参数 | 同上 |
| A3：新登录是否踢旧会话 | 决定「并发」还是「切换式」 | 同上（跨账号版需第二个账号） |
| A4：同一 cookie 建两个条目是否串话 | 验证缓存按 `account_id` 分片是否必要 | Task 2 |
| 服务端是否允许同 IP 多账号 | 账号风险，客户端无法证明 | 上线前自行评估 |
| 冷启动 / 内存 / 包体 | 方案第六节八项指标 | Task 5（Instruments 实测，不许估算） |

在 A1~A4 出结果前，默认值按保守取：`max_concurrent_sends = 1`、全局并发 1、
状态轮询 15 min ±20%。

---

## 合规与边界

- 多账号使用受上游服务条款约束，上线前自行评估。
- 本工程只做三件事来降低风险：网络与会话严格隔离、尊重上游频率（串行/错峰/退避）、
  客户端行为自洽（UA/头部/连接方式一致）。
- **不承诺不封号**。消除的是「客户端缺陷导致的账号关联」，不是平台主动判定。

---

## 下一步（Task 1）

1. 用真实账号跑 A1~A4，把结论和取值写回本 README。
2. 录 5 条真实帧替换 fixture，`captured: true`。
3. 裁剪 `legacy.rs`：删审批 / side_chat / group / 媒体重编码等不用的编排，
   目标 6,901 → ≈2,900 行，同时消掉 6 条被 allow 的 clippy lint。
4. 加 CLI 子命令 `muse send --account A --prompt ...`，验证「关掉代理 → 报错退出且 0 次直连」。
