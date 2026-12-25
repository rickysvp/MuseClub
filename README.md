# Muse Club

只服务 **Muse**（muse.ai）一个 provider 的 macOS 多账号桌面端：2~10 个账号集中管理、快速切换、
独立会话历史、额度可视、每账号独立出口。

它由早期原型项目里已经验证过的协议层移植而来，外壳全部重写；原型仓库不动，本仓库独立演进。

> 产品名一律为 **Muse Club**（窗口标题、菜单、界面文案同名）。应用 identifier 与本地数据目录
> 仍沿用旧标识，不做数据迁移，见下文「技术标识与数据目录」。

---

## 快速开始

| 项 | 要求 / 命令 |
|---|---|
| 运行环境 | Node ≥ 22、Rust ≥ 1.85、macOS ≥ 13 |
| 安装依赖 | `npm install` |
| 开发调试 | `npm run tauri dev`（窗口 + Vite 热更新） |
| 前端构建 | `npm run build`（`tsc --noEmit` + Vite 打包） |
| 跑测试 / 静态检查 | `cd src-tauri && cargo test`、`cargo clippy --all-targets -- -D warnings` |
| debug 打包 | `CARGO_NET_OFFLINE=true npm run tauri -- build --debug --bundles app` |

---

## 技术标识与数据目录

| 项 | 值 |
|---|---|
| 技术栈 | Tauri v2 + 原生 TypeScript（vanilla TS，无 React/Vue 等前端框架），单文件 CSS |
| 应用 identifier | `com.rickylau.musemanager`（保持不变） |
| 运行期数据目录 | `~/Library/Application Support/com.rickylau.musemanager/` |
| 数据库 | SQLite WAL，`synchronous=NORMAL`，`user_version=2` |
| 改名策略 | 产品改名 **不迁移历史数据**；旧数据继续落在上面的目录，不做自动搬迁 |

数据库文件为 `accounts.db`，密钥与媒体缓存都在该数据目录下。cookie 只以 AES-256-GCM 密文 BLOB
落库，测试断言密文里搜不到明文标记。

---

## 界面（UI）

视觉真源是 `design/DESIGN.md` 与 `design/mock-dark.html` / `design/mock-light.html`，实现须按 mock
逐像素对齐，不得自行加渐变、圆角、阴影或装饰插画。

### 布局规格

| 项 | 规格 |
|---|---|
| 窗口 | 1040×720（最小 900×600），`titleBarStyle: Overlay` |
| 三栏宽度 | 222 / 240 / 1fr，栏间 1px 发丝分割线 |
| 顶部拖拽条 | 38px 高；红绿灯按钮 12px、间距 8px、左内边距 14px |
| 主栏工具条 | 44px 高 |
| 账号行 | 紧凑行，高约 62px（不是卡） |
| 会话行 | 40px；`is_thread` 会话缩进 12px + 左侧 1px 竖线表示分支 |
| 消息图片 | 最大宽 280px |
| Composer | 约 105px 高；**Enter 发送 / Shift+Enter 换行**（`⌘↩` 保留兼容，提示文案为 `⏎ 发送 · ⇧⏎ 换行`） |
| 主题 | 深色、浅色两套，跟随系统 |

### 左栏（账号）

侧栏只放三块：`账号` 章节 + 紧凑账号行 + 一行出口描述，底部是「登录新账号 / 设置」。

- **账号行（62px，非会员卡）**
  - 第一行：头像 24px（首字母 + 右下 5px 荧光方块）+ 名称 13/600 + 右侧 5px 状态点。
  - 第二行 mono 10px：左侧出口公网 IP，右侧是**上游真值**——
    - 上游给了百分比：`5%` + 一条 2px 荧光条（宽度 = 已用百分比），tooltip 里带套餐 / 重置时间 / 附加额度；
    - 只有文案没有百分比：`额度 5% used`（上游原文）；
    - 什么都没给：`额度 N/A`，鼠标悬停给出具体原因，设置 sheet 里写出 HTTP 与缺失字段。
    - 没有数字就**不画条**（不出现空进度条）。
  - 选中行 = 1px 描边 + raised 底 + 左侧 2px 荧光竖条。
- **出口描述行**（账号行下方一行 9.5px）：`直连 · 未配置代理` 或
  `代理 · socks5h://host:port`，点击打开出口编辑。
- **系统权限**收进「设置」sheet，共三行：屏幕录制、辅助功能（接 `perm_status` /
  `perm_request`，状态点 + 深链跳系统设置），浏览器控制为静态「按请求」展示，不接后端命令。
- **已废除、不再出现在界面**：会员卡（`MUSE CLUB` / `No. 01` / 本机消息 / 登录时间）、
  最近活动、侧栏里的系统权限块。

### 额度来源（协议，已实测）

muse.ai 是 Next.js（Turbopack）应用，额度**不在任何页面 RSC 里**，只能走订阅的 **server action**：

```
POST https://muse.ai/
Cookie: <账号 cookie>
Next-Action: <fetchSubscriptionAction 的 id，42 位 hex，每期构建会变>
Content-Type: text/plain;charset=UTF-8
Accept: text/x-component
Origin: https://muse.ai
Referer: https://muse.ai/
sec-fetch-site: same-origin   sec-fetch-mode: cors   sec-fetch-dest: empty
Accept-Language: zh-CN,zh;q=0.9
User-Agent: <Chrome UA>

[{"includeAgreement":true}]
```

返回 RSC 文本，第 2 行就是真值：

```
1:{"success":true,"subscription":{"subscriptionType":"FREE","tier":{...},"usage":{"state":"METERED","percentUsed":5,"resetsAt":1798567440,"quotaStatus":"SUFFICIENT"},"statusSubtitle":"周限额重置时间：12月29日","usageRowLabel":"免费版","usageRowValueLabel":"已使用 5%","topupBalance":40000000,"topupTotal":40000000,"topupRowValueLabel":"已使用 0%（剩余 10 亿个词元）",...}}
```

**取数顺序**（`src-tauri/src/muse/quota.rs`，拿到即停）：

1. 进程内已发现的 action id（缓存，省掉一次扫 chunk）；
2. `a`：带真 cookie GET `/`、`/settings`、`/settings/billing`、`/account`、`/upgrade`、`/pricing`，
   从 HTML + RSC 里 grep `percentUsed` / `usage` / `quota` / `tier` / `topup` / `subscription`（**实测这些页面都没有额度**，
   只有 `subscription` 这类讲稿里的词，属于必然落空、但保留为第一道检查）；
3. `b`：从页面 HTML 收集 `/static/immutable/chunks/*.js` 等脚本（最多 300 个、每批 12 个并发），
   用 `createServerReference("<id>","<name>")` 正则出 server reference，名字含 `Subscription` 的直接 POST；
4. 仍失败则 `Attempt` 里逐条留 HTTP / 字节数 / 命中键，交给设置 sheet 原样显示。

**踩过的坑**（都是 4xx 的真实原因）：写死旧 action id → `409`；拿 commit hash 当 action id → `400`；
把 id 截成 40 位（这台 build 的 id 是 **42 位** hex）→ `400`；缺 `sec-fetch-*` / `Accept-Language` / Chrome UA
→ `403 {"error":"Forbidden"}`；静态 chunk 不带 cookie 下载 → `{"error":"Authentication required"}`。

**本机实测值（2026-12-24，账号 `Muse`，直连出口 14.187.39.57）**：
`percentUsed=5`、`usage.state=METERED`、`quotaStatus=SUFFICIENT`、`resetsAt=1798567440`（周限额，12 月 29 日重置）、
套餐 `Muse 免费版`、附加额度 `40000000/40000000`（已用 0%，剩余 10 亿词元）。
侧栏显示的就是 `5%`（= `usage.percentUsed`）。拿不到时显示 `额度 N/A` 并在设置里写出原因，不猜、不缓存旧值、不补百分比。

**动作 id 一律现抓，不写死。** 早期写死的 `40e0249e…` 上游已经换成 `409`，所以连「兜底常量」都删了：
缓存里没有就直接扫 chunk 拿 `fetchSubscriptionAction` 的 server reference（本期就是 `40c985ea…5871`）。
前端的额度刷新对同一账号**去重**（启动时账号列表与选中账号都会触发），只有真拿不到才在设置 sheet 里
跑一次 `quota_diagnose` 把 a/b/c 每步的 HTTP / 字节数 / 命中键列出来。

### 强调色用法

品牌荧光绿 `#C6FF3D`（on-accent 为 `#0B0B0C`）**只**用于以下位置，不得大面积铺底或另作他用：

- 选中行左侧 2px 竖条
- 主按钮底
- 状态点
- 卡片底 1px 线
- 右上角 L 形角标
- `按请求` 文字
- 侧栏额度百分比左侧的 2px 细条（有百分比才出现）

其余文字、背景、分割线全部走 DESIGN.md 里的深色 / 浅色 token 阶，不引入第二种强调色。

---

## IPC 命令面

后端命令统一在 `src-tauri/src/commands.rs` 注册，前端封装在 `src/api.ts`。命令名与源码函数名一一对应，
当前共 **26 个命令**：

**账号**

| 命令 | 作用 |
|---|---|
| `account_list` | 列出全部账号 |
| `account_add` | 添加账号（别名、cookie、可空代理 URL） |
| `account_remove` | 删除账号 |
| `account_update` | 更新别名 / cookie / 代理；代理传空串 = 清掉出口回到直连 |
| `account_pause` | 暂停 / 启用账号（暂停后不发送、不自动刷状态） |
| `account_overview` | 本机消息条数 + 最近三条动静 |
| `import_cookies` | CSV 批量导入，每行 `别名,cookie,代理URL`，返回导入 / 跳过计数 |

**登录**

| 命令 | 作用 |
|---|---|
| `login_start` | 开一个独立 data store 的登录窗，返回该账号 uuid |
| `login_check` | 轮询读取该 profile 的 cookie；成功返回 Cookie 头，未登录返回 `null` |
| `login_cancel` | 关闭登录窗并清理该 profile |

**会话与聊天**

| 命令 | 作用 |
|---|---|
| `thread_list` | 本地 thread 与上游 session 合并后的会话列表 |
| `chat_send` | 发起一条可取消的对话轮次，返回 `turnId` |
| `chat_history` | 拉取某账号 / 会话的本地消息历史 |
| `chat_cancel` | 取消指定轮次 |
| `status_refresh` | 刷新单账号鉴权态与额度快照（含额度取证回退） |
| `quota_diagnose` | 额度取证：把 a/b/c 每步的 HTTP / 字节 / 命中键原样返回给设置 sheet |
| `approval_list` | 拉取上游真实待审批列表（`GET /approvals`），失败带回错误原因 |
| `approval_decide` | 对一条待审批回包（`POST /approvals/{id}/decide`） |

**出口与系统权限**

| 命令 | 作用 |
|---|---|
| `egress_ip` | 用该账号自己的出口请求公网 IP 回显；直连也测本机出口 IP；探测失败返回 `null`，UI 显示 `—`，不缓存旧值 |
| `perm_status` | 读取系统权限状态（屏幕录制 / 辅助功能 TCC） |
| `perm_request` | 申请指定系统权限（`kind = screen | accessibility`），再深链到系统设置 |

**设置与备份**

| 命令 | 作用 |
|---|---|
| `settings_get` | 读取设置项 |
| `settings_set` | 写入设置项；直连放行等进程级策略改完即时生效 |
| `export` | 导出备份 JSON 到数据目录下的 `exports/` |

**调试**

| 命令 | 作用 |
|---|---|
| `debug_note` | 仅 debug 构建：前端把一行字打到 stdout；release 中不存在 |

事件共 5 个：

| 事件 | 载荷 | 含义 |
|---|---|---|
| `chat_delta` | `turnId / accountId / delta` | 一轮回复的流式增量文本 |
| `chat_done` | `turnId / accountId / text / media / error` | 一轮结束，带回文本、媒体与错误 |
| `account_status` | `accountId / authState / paused / quota* / detail` | 账号状态刷新回执 |
| `approval_needed` | `accountId / threadId / partialText / approval` | 上游推来一条待审批请求 |
| `approvals_changed` | 无载荷 | 审批列表有变化，前端去拉一次真列表 |

---

## 架构

单窗口 WebView，前端 vanilla TS，后端 Rust core 分层：

| 层 | 职责 |
|---|---|
| Registry | 账号 CRUD + 状态刷新，出口解析在这里把关 |
| Scheduler | 单 tick 驱动；定时扫描「谁该刷新」 |
| ChatService | 一条消息 = 一个可 cancel 的 turn |
| Store | SQLite WAL，cookie AES-256-GCM 字段级加密 |
| `net::egress` | 一账号一出口；出口可为空 = 直连（界面显式警告） |
| `muse::login` | 独立 data store 登录窗 + cookie 读取移植 |
| `muse::legacy` | 从原型移植的 Noise / 上传 / 事件流 |
| `muse::http` | 协议 HTTP 客户端，fail-closed |

主要目录：

```
src/                     前端（vanilla TS + 单文件 CSS，零框架）
  api.ts                 IPC 封装与类型（命令面唯一出口）
  main.ts / state.ts     列表与聊天渲染、流式增量追加
src-tauri/src/
  muse/endpoints.rs      上游常量唯一真相（改版只改这里）
  muse/login.rs          登录窗（独立 data store）+ objc2 cookie 读取
  muse/legacy.rs         移植资产（Noise、分片上传、事件流）
  muse/http.rs           协议 HTTP 客户端（fail-closed）
  muse/creds.rs          账号级网关凭证缓存
  muse/session.rs        一个账号 = 出口 + cookie + 串行锁
  muse/approvals.rs      审批请求 / 决策协议
  muse/probe.rs          出口公网 IP 回显探测
  net/egress.rs          EgressAdapter 接口 + 占位实现 + SOCKS5h/CONNECT
  store/{db,crypto}.rs   表结构、迁移、字段级加密
  core/{registry,scheduler,chat,permissions}.rs
  commands.rs / lib.rs   命令、事件、窗口
src-tauri/tests/fixtures/  协议帧 fixture
```

---

## 关键设计决策

1. **登录窗一次性、按账号隔离**：点「登录新账号」开独立 WebviewWindow，
   `data_store_identifier = uuid 的 16 字节`，两个账号的 cookie 物理隔离、互不覆盖；
   登录成功后读出 cookie 加密落库、关窗、清理 profile。
2. **不做连接池**：按轮建连 + 同账号串行锁。握手占一轮对话 1~5%，连接池会引入状态机、
   空闲回收、代理切换失效三类 bug；只有实测建连 > 600ms 才考虑引入。
3. **单定时器**：一个 tick 驱动额度刷新 / 重连 / 超时，不是每账号一个 timer。
4. **命令面收敛**：命令与事件数量以 `commands.rs` 注册为准，命令越少契约越稳；`debug_note` 只存在于 debug 构建。
5. **出口可空但显式**：账号代理可以为空 = 直连，界面打黄条「未配置出口，直连中」；
   配了代理但解析失败时仍 fail-closed，绝不静默回退直连。是否允许直连的顺序：
   `MUSE_ALLOW_DIRECT` 环境变量优先 → 设置项 `allow_direct`，默认值 debug 开、release 关
   （生产默认 fail-closed）。
6. **凭证缓存按 `account_id` 分片**：修复了旧的 `sha256(cookie+proxy)` 键 + 整表 `clear()`
   失效问题，改 A 的 cookie 不再让 B~J 凭证全部失效。
7. **上游常量单一真相**：origin、Noise WS、sub action id、Noise 模式串、UA / `sec-ch-ua`
   全部收进 `muse/endpoints.rs`，上游改版只改一个文件。
8. **上游会话 / 分支是平铺的**：session 字段里没有 `parent_session_id` / `forked_from`，
   UI 只能展示「主 / 分支」徽标 + 平铺列表，本地 `ThreadView.parentId` 永远为空，不猜父子关系。
9. **本地 thread 与上游 session 同 id 空间**：`thread_id` 就是上游 `session_id`；本机新建会话
   用 `local-<uuid>` 前缀，发送时不带 `session_id`，避免把本地 id 当上游 id 发上去。

---

## 数据模型

```
accounts(id, alias, cookie_enc BLOB, proxy_url, auth_state, paused,
         quota_used, quota_total, quota_reset_at, last_checked_at, created_at)
messages(id, account_id, thread_id, role, content, created_at, media TEXT)
settings(key, value)
PRAGMA journal_mode=WAL; synchronous=NORMAL; user_version=2
```

- 迁移用 `user_version` + 每版本一个小函数，不做整行 JSON blob；v1→v2 只做
  `ALTER TABLE … ADD COLUMN`（`messages.media` / `accounts.paused`），幂等，老行读出为 NULL。
- `media` 列存 `[{kind,mime,name,sizeBytes,path,url,error}]`；文件本体在
  `data_dir/media/<account_id>/<sha256前16>.<ext>`，前端用 asset 协议（`convertFileSrc`）读取，
  assetProtocol scope 只放开 `$APPDATA/media/**`。

---

## 依赖预算与已知偏差

预算目标：代码 ≈ 7,500 行、运行时依赖 13~14 个、常驻内存 ≤ 120MB、冷启动 ≤ 1.2s、包体 ≤ 14MB。

Rust 运行时依赖：`tauri`、`serde`、`serde_json`、`tokio`、`reqwest`、`tokio-tungstenite`、
`snow`、`sha2`、`base64`、`uuid`、`rusqlite`、`url`、`futures-util`、`aes-gcm`；
macOS 另有 `objc2`、`block2`、`objc2-foundation`、`objc2-web-kit`（只读 cookie 用）。

以下偏差都是有意为之，不要默默改回去：

| 偏差 | 原因 |
|---|---|
| 比方案多一个 `futures-util` | 移植的 Noise 代码直接用 `SinkExt/StreamExt`，去掉它就得改写移植代码，得不偿失 |
| 多一个 `aes-gcm` | 方案要求 AES-256-GCM 字段级加密，但依赖清单漏列加密库，属方案自身遗漏 |
| 密钥先落 0600 文件，未进 Keychain | 首阶段要能跑；后续换 Keychain 只改 `crypto::KeyMaterial` 一处，密文格式不变 |
| UA / `sec-ch-ua` 仍是 Chrome 136 | 不拿没验证的版本号去「升级指纹」，版本必须与真实浏览器 / TLS 栈一致；集中定义，后续校准 |
| `legacy.rs` 模块级关掉 6 条样式类 clippy lint | 上游遗留风格；后续裁剪时逐条修掉，功能类 lint 仍开启 |
| 未加 ESLint | 当前 CI 门槛是 `typecheck + clippy + test`；ESLint 规则随前端梳理一起上，避免现在加依赖 |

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

这 5 条目前是按代码结构合成的（手上没有可用账号录制）。后续须用真实账号重录并把
`captured` 改成 `true`：只有真实帧才能证明协议没变；格式不用改，只替换 `wire` 里的值。

---

## 图标

应用图标由 `design/icon.swift` 生成，可复跑：

```
swift design/icon.swift
```

流程：Swift + CoreGraphics / AppKit 画 1024×1024 母版 PNG → `sips` 缩放出 iconset 全尺寸 →
`iconutil` 打 `icon.icns`；不依赖 Pillow / Python。产物落在 `src-tauri/icons/`：
`icon.icns`、`icon.png`（1024）、`32x32.png`、`128x128.png`、`128x128@2x.png`，文件名与
`tauri.conf.json` 引用一致。

图标规格：1024 画布、近黑 `#0B0B0C` 圆角方形（圆角 230px，方形之外透明）；正中白色
`#EEF0F4` 几何单字「MC」；右下 96×96 实心荧光绿 `#C6FF3D` 方块，距右 / 下各 150px，不圆角、
无发光；无渐变、无阴影、无高光、无装饰插画、无 emoji。

---

---

## 验收截图

`docs/acceptance/` 里三张图都是 app 自己渲染出来的帧（规模见文件名）：

| 图 | 说明 |
|---|---|
| `quota-sidebar-dark.png` | 深色全窗：侧栏第二行右侧 `5%` + 2px 荧光条（真实上游值，不是占位） |
| `enter-send.png` | `⏎` 真发一条消息 → 流式回复落地；提示文案 `⏎ 发送 · ⇧⏎ 换行` |
| `settings-quota.png` | 设置 sheet 的额度小节：已用 / 套餐 / 重置 / 额外额度 / 来源 |

锁屏或窗口被遮挡时 `screencapture` 只能拿到黑图，debug 构建另有离屏抓帧钩子：
`MUSE_UI_SNAPSHOT=<png>` + `MUSE_UI_SNAPSHOT_MS=<ms>`（走 `WKWebView.takeSnapshotWithConfiguration:`，
抓帧前会 eval 两次 `document.body.offsetHeight` 把挂起的 JS 队列冲开，实际落盘在 `<ms>+10s`）。

---

## 非目标（防止范围蔓延）

以下功能**不做**，加了就等于放弃预算这条线：

- 群聊 / 多 agent 编排 / 任务委托
- MCP、电脑操作（截图、键鼠）、笔记、文档解析、PDF 抽取
- 云同步服务、自建 relay、sing-box
- 其他 provider
- 移动端、Windows / Linux
- 设备指纹伪造、验证码破解、批量注册、封号后自动换 IP 重登

---

## 合规与边界

- 多账号使用受上游服务条款约束，上线前自行评估。
- 本工程只做三件事来降低风险：网络与会话严格隔离、尊重上游频率（串行 / 错峰 / 退避）、
  客户端行为自洽（UA / 头部 / 连接方式一致）。
- **不承诺不封号**。消除的是「客户端缺陷导致的账号关联」，不是平台主动判定。
