# Muse Manager

只服务 **Muse** 一个 provider 的 macOS 多账号桌面端：2~10 个账号集中管理、快速切换、
独立会话历史、额度可视、每账号独立出口。

它由「叠号」（`/Users/ricky/AICode/Agents`，15 万行）里已经验证过的协议层移植而来，
外壳全部重写。**那个仓库不动**，本仓库独立演进。

---

## 当前进度：应用内登录已落地（v0.0.1 + login）

三件硬需求都已实现，前端/后端/打包全跑过：

| 需求 | 实现 |
|---|---|
| 应用内真登录 | `login_start(alias)` / `login_check(uuid)` / `login_cancel(uuid)`，每个账号独立 `data_store_identifier`（uuid 16 字节）+ 独立 `data_directory`（非 macOS） |
| cookie 读取移植 | `muse/login.rs` 逐字移植上游 `platform.rs::read_macos_cookies_for_url`（`dataStoreForIdentifier` + `WKHTTPCookieStore::getAllCookies`，objc2 + block2），只搬「读」 |
| 出口可空 | `account_add(proxy_url: Option<String>)`，空 = 直连 + UI 黄条「未配置出口，直连中」；配了代理但解析失败仍 fail-closed，绝不静默回退 |

已验证的事实（不是估的）：

- `cargo test` → **43 passed**（含 login 6 + db 新增 3 + egress 改 2）
- `cargo fmt --check` 通过；`cargo clippy --all-targets -- -D warnings` → 0 warning
- `npx tsc --noEmit` → 0 error；`npm run build` → `js 11.30 kB / css 4.97 kB`
- debug 包：`src-tauri/target/debug/bundle/macos/MuseManager.app`（45.97 MiB）
- dev 自检（`MUSE_LOGIN_SELFTEST=1`，仅 debug）两次 PASS：
  - 两个 data store 的 cookie **互不覆盖**（A 只看到 `mm_probe=A`，B 只看到 `mm_probe=B`，
    且各自读到不同的真实 `hatch_native_auth_*`，拼出的 header 互不相同）
  - `login_cancel` 关窗 + 清理后，`login_check` 返回「登录窗口已关闭」，前端停止空转轮询
- 联网冒烟（`cargo test --test live_smoke -- --ignored`）：假 cookie 打真实 muse.ai →
  `auth_check` / `send_and_stream_reply` 都给出干净 `NeedsAuth("Muse 登录已过期")`，不挂死不 panic

**还没验证的**（见「未验证清单」）：用真实 muse.ai 账号走完登录 → 主窗口出现账号 →
发消息收到流式回复；两账号各自的 `status_refresh`；真实协议帧；包体/内存/冷启动。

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

## 登录流程（唯一进账号的方式）

```
点「登录新账号」→ login_start(alias) → uuid
   └ WebviewWindow(label=login-<uuid8>, data_store_identifier=uuid 的 16 字节)
       └ 你在窗口里登录 https://muse.ai/
           └ 前端每 2s 调 login_check(uuid)
               ├ 读该 store 的全部 cookie → 域白名单(muse.ai/meta.ai/hatch.ai/metaaivm.com)
               │  → 去过期/去噪声 → 按 path 长度倒序拼成 "k=v; k=v"
               └ 再探测 /api/auth/check（4s 节流）——**两个条件都满足才算登录成功**
                   └ 拿到 cookie → account_add(alias, cookie, null) 落库（AES-256-GCM）
                       → login_cancel(uuid) 关窗 + removeDataOfTypes 清 profile → 刷新列表
```

为什么必须探 `/api/auth/check`：muse.ai 匿名访问也会下发 `hatch_native_auth_csrf/temp/
device/state`，只看「有没有 cookie」会误建一个必然 401 的账号。也因此
`is_noise_cookie_name` 移植时对 `hatch_` / `muse_` 前缀做了唯一豁免——上游的 "csrf"
子串规则会把 POST 必带的 CSRF cookie 误杀。

用户手动关掉登录窗时，`login_check` 返回「登录窗口已关闭，请重新点「开始登录」」，
前端停止轮询并点亮按钮，不会空转。

`muse.ai` 根路径对匿名访客会跳到 Stripe 的「请验证你是真人 / 支付方式」页；`/login`、
`/signin`、`/app` 等都是 401。所以登录窗落 `https://muse.ai/`，站内的登录/订阅入口自己点。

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
                       │ 17 个 IPC 命令 + 3 个事件
┌──────────────────────▼───────────────────────────────┐
│ core                                                  │
│  Registry   账号 CRUD + 状态刷新（出口解析在这里把关）  │
│  Scheduler  单 tick 1s，每 30s 扫一次「谁该刷新」       │
│  ChatService 一条消息 = 一个可 cancel 的 turn          │
│  Store      SQLite WAL，cookie AES-256-GCM 字段级加密  │
├───────────────────────────────────────────────────────┤
│ net::egress   1 账号 1 出口；出口可为空=直连（显式警告） │
│ muse::login   独立 data store 登录窗 + cookie 读取移植   │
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
  muse/login.rs          登录窗（独立 data store）+ objc2 cookie 读取
  muse/legacy.rs         移植资产（Noise、分片上传、事件流）
  muse/http.rs           协议 HTTP 客户端（fail-closed）
  muse/creds.rs          账号级网关凭证缓存
  muse/session.rs        一个账号 = 出口 + cookie + 串行锁
  net/egress.rs          EgressAdapter 接口 + 占位实现 + SOCKS5h/CONNECT
  store/{db,crypto}.rs   3 张表、迁移、字段级加密
  core/{registry,scheduler,chat}.rs
  commands.rs lib.rs     17 个命令、事件、窗口
src-tauri/tests/fixtures/ 5 条线格式帧
```

---

## 关键设计决策

1. **登录窗一次性、按账号隔离**：点「登录新账号」开一个 520×800 的 WebviewWindow，
   `data_store_identifier = uuid 的 16 字节`，所以两个账号的 cookie 物理隔离、互不覆盖；
   登录成功后把 cookie 读出来落库（加密）、关窗、清理 profile。
2. **不做连接池**：按轮建连 + 同账号串行锁。握手占一轮对话 1~5%，池会引入
   状态机、空闲回收、代理切换失效三类 bug。只有实测建连 > 600ms 才引入。
3. **单定时器**：一个 1s tick 驱动额度刷新/重连/超时，不是「每账号一个 timer」。
4. **命令面 17 个**：`account_list / add / remove / update / pause / import_cookies /
   status_refresh / chat_send / chat_history / chat_cancel / thread_list /
   settings_get / settings_set / export` + `login_start / login_check / login_cancel`；
   事件 3 个：`chat_delta / chat_done（带 media） / account_status`。
   debug 构建另有 `debug_note`（把前端一行字打到 stdout，release 没有）。
5. **出口可空但显式**：`Account.proxy` 可以是 NULL = 直连，UI 上打黄条
   「未配置出口，直连中」，日志每次发送都标注「（直连，出口未配置）」。**配了代理但解析
   失败时仍 fail-closed，绝不静默回退直连**。是否允许直连的顺序：`MUSE_ALLOW_DIRECT`
   环境变量（1/true、0/false）优先 → 设置项 `allow_direct`，默认值 `cfg!(debug_assertions)`
   （debug 开、release 关，即生产默认 fail-closed）。
6. **凭证缓存按 `account_id` 分片**：旧的 `sha256(cookie+proxy)` + 整表 `clear()`
   已修（`muse/creds.rs` + `legacy.rs::invalidate_account_caches`）。
7. **上游常量单一真相**：`MUSE_ORIGIN`、`DEFAULT_MUSE_NOISE_WS`、
   `DEFAULT_MUSE_SUB_ACTION_ID`、Noise 模式串、UA/`sec-ch-ua` 全部收进
   `muse/endpoints.rs`，上游改版只改一个文件。

---

8. **上游「会话 / 分支」是平铺的，没有父子字段**：`GET /api/session/list`（Noise 一元通道）
   实测 200，每条 session 的字段全集是 `archived, can_send_actions, can_send_messages,
   created_at_ms, is_primary, is_thread, pinned, session_id, snippet, status, title,
   unread_count, updated_at_ms` —— **没有 `parent_session_id` / `forked_from`**。
   所以 UI 只能展示「主 / 分支」徽标 + 平铺列表，`ThreadView.parentId` 永远为空
   （代码里写死为 None 并注明不猜）。`/session/list` 去掉 `/api` 前缀同样 200。
9. **本地 thread 与上游 session 是同一个 id 空间**：`thread_id` 就是上游 `session_id`；
   本机新建的会话用 `local-<uuid>` 前缀，发送时**不带** `session_id`（见
   `core/chat.rs::upstream_session_id` 的单测），避免把本地 id 当上游 id 发上去。

---

## dev 自检钩子（只 debug 构建，release 里不存在）

| 环境变量 | 作用 |
|---|---|
| `MUSE_MEDIA_SELFTEST=<prompt>` | 启动 3s 后用第一个账号发一句，验证「回复→媒体落盘→气泡出图」 |
| `MUSE_LOGIN_SELFTEST=1` | 走一遍登录窗流程 |
| `MUSE_UI_OPEN_EDIT=1` | 打开「编辑账号」弹窗 |
| `MUSE_UI_SAVE_EDIT=1` | 打开弹窗并提交（别名原样回写） |
| `MUSE_UI_PAUSE=1` | 点一下暂停 / 启用 |
| `MUSE_UI_THREAD=<session_id>` | 等会话下拉里出现这条后切过去 |
| `MUSE_UI_DUMP=1` | 把下拉选项 / 选中值 / 消息条数打回 stdout（配合 `MUSE_UI_DELAY_MS`） |

桌面坐标点击在这台机器上会误触别的窗口，所以自检一律「前端 eval 点自己的 DOM」，
不做系统级点击。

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
messages(id, account_id, thread_id, role, content, created_at, media TEXT)  -- idx_msg(account_id, thread_id, created_at)
settings(key, value)
PRAGMA journal_mode=WAL; synchronous=NORMAL; user_version=2
```

- cookie 只以密文 BLOB 落库；测试断言密文里搜不到明文标记。
- 迁移用 `user_version` + 每版本一个小函数，不做整行 JSON blob；v1→v2 只做
  `ALTER TABLE … ADD COLUMN`（`messages.media` / `accounts.paused`），幂等，老行读出来是 NULL。
- `media` 列存 `[{kind,mime,name,sizeBytes,path,url,error}]`；文件本体在
  `data_dir/media/<account_id>/<sha256前16>.<ext>`，前端用 asset 协议
  （`convertFileSrc`）读，`tauri.conf.json` 的 `assetProtocol.scope` 只放开 `$APPDATA/media/**`。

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
| A5：真实账号登录 → 建号 → 发消息 → 流式回复 | 登录链路的最终验收 | 有账号时立刻（本仓库尚未跑过） |
| A6：两账号 cookie 不互相覆盖（真实登录态） | 多账号的核心保证 | 同上；`MUSE_LOGIN_SELFTEST=1` 已用探针 cookie 证明隔离成立 |

在 A1~A4 出结果前，默认值按保守取：`max_concurrent_sends = 1`、全局并发 1、
状态轮询 15 min ±20%。

---

## 合规与边界

- 多账号使用受上游服务条款约束，上线前自行评估。
- 本工程只做三件事来降低风险：网络与会话严格隔离、尊重上游频率（串行/错峰/退避）、
  客户端行为自洽（UA/头部/连接方式一致）。
- **不承诺不封号**。消除的是「客户端缺陷导致的账号关联」，不是平台主动判定。

---

## 下一步

1. **用真实账号走一遍完整链路**（唯一没验的验收点）：登录 → 主窗口出现账号 →
   发一条消息收到流式回复；再登第二个账号，确认两者 cookie 指纹不同、`status_refresh`
   都正常。手上没有可用 muse.ai 凭据时无法代跑。
2. 录 5 条真实协议帧替换 `tests/fixtures/`，`captured: true`。
3. 裁剪 `legacy.rs`：删审批 / side_chat / group / 媒体重编码等不用的编排，
   目标 6,901 → ≈2,900 行，同时消掉 6 条被 allow 的 clippy lint。
4. release 构建 + 签名/公证；届时 `allow_direct` 默认 false，应用内登录会因无法探测
   `/api/auth/check` 停在「等待登录」——要么给账号配出口，要么显式开 `MUSE_ALLOW_DIRECT`。
