# Muse 多账号管理器 · 开发与维护方案

**目标**：做一个只服务 Muse 的多账号桌面端 —— 多账号集中管理（2~5 个）、1 条活跃连接 + 快速切换、独立会话、独立代理、额度可视，**代码量 ≤ 6,800 行、包体 ≤ 14MB、常驻内存 ≤ 120MB、冷启动 ≤ 1.2s**，打包为可分发 macOS App。

**结论先说**：不要改造现有「叠号」（15 万行），**移植协议层、重写外壳**。因为 Muse 唯一的难点（Noise 协议 + 网关凭证 + 额度解析）已经写好了，且耦合极低 —— `protocol_muse.rs` 只依赖 4 个内部模块；而现有外壳才是全部技术债所在（27,420 行 `main.ts`、9,806 行 `bindEvents`、158 个 IPC 命令）。

---

## 零、前置结论：多个 Muse 账号能同时在线吗？

**能，但只被证明了一半。** 必须把这件事拆成三层看，不能笼统回答"可以"。

| 层 | 问题 | 结论 | 依据 |
|---|---|---|---|
| **数据层** | 不同账号的 cookie / 连接 / 缓存能否互不干扰？ | ✅ **已证明** | 会话按 `AccountKey{provider, uuid}` 建模；`lock_muse_turn` 按 `base_account_key` 分配独立 `tokio::Mutex`（`session_manager/mod.rs:1241`）→ 同账号串行、不同账号并行；凭证缓存键 = `sha256(cookie + proxy)`（`protocol_muse.rs:217`）；测试里直接构造了 m1/m2/m3 三个 Muse 账号（`session_manager/tests.rs:46-49`） |
| **调度层** | 代码里有没有"全局只允许一个 Muse"的隐式约束？ | ⚠️ **基本没有，但有一处真缺陷** | 见下文 0.1 |
| **服务端** | Muse 是否允许同一 IP/设备同时保持 N 个不同账号的会话？ | ❓ **未知，必须实测** | 本地代码无法证明；Meta 系产品存在设备级会话绑定与同 IP 风控的可能 |

### 0.1 现有实现里，与多账号冲突的地方（移植时必须修）

1. **`invalidate_account_caches` 会清空所有账号的凭证缓存**
   `protocol_muse.rs:1068` 里对 `MUSE_CREDS_CACHE` 直接 `guard.clear()`，而缓存键是按 cookie 哈希分账号的。后果：给账号 A 换了 cookie 或代理，账号 B~J 的网关凭证全部失效，下一条消息各自重付一次凭证拉取 + WS 握手（约 150~300ms × N）。**这不是崩溃级 bug，但它是"账号越多越慢"的典型来源，和"提高性能"的目标直接冲突。**
   修法：缓存改为 `HashMap<AccountId, Creds>`，失效只 `remove(account_id)`。

2. **产品层是"单活跃账号"假设**
   `active_slot` 只有一个（`session_manager/mod.rs`），桌面端靠 `warm_pool` + `desktop_extra_webviews` 兜多窗口。也就是说：**并发能力在协议层存在，但产品从没把它当一等公民**。新方案要显式提供"N 个账号同时在线"，而不是靠额外窗口打补丁。

3. **每账号一个 WebView 的预热池按"可见性"调度**（`webview_lifecycle` 里 5 分钟不可见就跳过），这是为单账号切号设计的，直接搬到多账号会把内存放大 N 倍 —— 所以新方案去掉了 WebView 常驻，这条不复用。

### 0.2 单账号验证（A1–A4，只用你现有的账号）

关键判断：所谓"多账号并发"，技术约束其实只有一条 —— **同一出口 IP 下能不能同时维持多条会话**。用**同一个账号**在同一 IP 并发多条连接，就是这件事的严格上界：同账号都能并发，不同账号（独立主体、独立 cookie）只会更宽松。所以 1 个账号能验掉八成。

| 步骤 | 操作 | 通过标准 | 失败含义 |
|---|---|---|---|
| **A1** | 用同一 cookie 同时建 3 条 Noise WS，各发 1 条 | 3 条都正常返回 | 服务端同账号单会话 → 并发不可用，只能"1 活跃" |
| **A2** | 5 分钟内连发 20 条 | 无 429 / 5xx | 有限流 → 记阈值，做节流参数 |
| **A3** | **同一账号**在无痕窗口/手机再登录一次，回来查旧 cookie 的 `auth_check` | 旧 cookie 仍有效 | 服务端"新登录踢旧会话" → 多账号会互相挤，产品必须改成切换式 |
| **A4** | 同一 cookie 在「叠号」里导入成两个账号条目，交替发 10 轮 | 互不影响、无串话 | 客户端隔离有 bug（缓存键用 cookie 哈希，见 4.2） |

只有一件事必须两个账号：**不同账号之间是否互相踢、是否被同 IP 关联限流**。三个选择，按成本排序：

1. **花 5 分钟用一个新邮箱注册第二个账号**，只跑 A3 的跨账号版 —— 这是唯一"非做不可"的一项，成本最低，推荐。
2. **不做，接受观察**：产品按"1 活跃 + 快速切换"设计，不把并发当前提（见 4.2 修订），风险从"致命"降为"体验降级"。
3. 用可抛弃邮箱注册，测完即弃（不建议，违反平台规则的风险大于收益）。

**判定与后果**：
- A1 或 A3 失败 → **不做并发**，但**产品仍成立**：切换式（切账号 = 重新握手 ≈ 300ms，用户几乎无感）。这一条很关键 —— 上一版把并发写成前提，是过度设计。
- A2 失败 → 加节流参数，`max_concurrent_sends=1`、`poll_jitter` 打开。
- A4 失败 → 移植时必须把凭证缓存键从 `sha256(cookie)` 改成 `account_id`（`protocol_muse.rs:217` 现在是 cookie 哈希，同一 cookie 两个条目会共享缓存 → 串话）。

**结论修正**：并发从"产品前提"降级为"优化项"。2~5 个账号的日常使用，1 条活跃连接 + 快速切换完全够用，而且代码更少（去掉连接池约 300 行）。这一步仍然要在写代码前做，但门槛从"决定做不做"变成"决定并发上限取 1 还是 3"。

---

## 一、现状实测（决定方案的事实）

| 事实 | 数据 | 来源 |
|---|---|---|
| Muse 协议层已完备 | 6,428 行：`auth_check` / `fetch_account_status` / `fetch_gateway_creds` / Noise_XX WS / 分片上传 / 事件流 | `protocol_muse.rs` |
| 聊天已走协议，不需要 WebView | `send_and_stream_reply(proxy, cookie, prompt, attachments, tx)` | `direct_chat.rs:1901`、`protocol_muse.rs:5310` |
| 但 Muse 账号在桌面端仍绑定 WebView | 轻量模式仅对 `dot` 自动开启；Muse 走 `warm_pool` + `webview_lifecycle` | `session_manager/mod.rs:1055`、`1405` |
| 协议层耦合极低 | 仅依赖 `protocol_client`(719 行)、`storage`(类型)、`proxy_bridge`(1 处 TCP)、`providers`(1 处) | `grep crate::` |
| 外壳是债务主体 | `main.ts` 27,420 行；`bindEvents` 9,806 行；158 个 command；535 个 Rust 文件级模块 | 质量审计报告 2026-12-19 |
| 打包链路已有雏形 | CI 出 universal dmg（macos-15，aarch64+x86_64），但**无签名、无公证、无更新器** | `.github/workflows/release.yml` |

**推论**：现在每个 Muse 账号维持一个 WKWebView（登录态 + 预热），而消息收发根本没用到它 —— 这是"一个进程干两份活"，也是内存和启动时间的唯一大头。**把 WebView 从常驻路径里彻底移除，性能问题就解决 80%。**

---

## 二、路线选择

| 维度 | A. 在「叠号」里加 Muse 精简模式 | B. 新建极简 App（推荐） |
|---|---|---|
| 可复用代码 | 100% | 约 2,900 行协议层直接移植 |
| 需要背的存量 | 15 万行、158 命令、535 模块、27k 行 UI | 0 |
| 编译时间 | 现有工程 8~12 分钟（Tauri 全量） | 目标 40 秒 |
| 回归成本 | 每次改动要回归 6 个 provider + 群聊 + MCP | 单 provider，回归清单 9 项 |
| 包体 / 内存 | 继续背 pdfjs、xcap、enigo、sing-box、zip、calamine 等 | 只留 12 个 crate |
| 风险 | 改一处影响其他 provider，历史包袱拖死迭代 | 协议层失效风险，但有现成端点与降级策略 |

**选 B**。理由不是"新的一定好"，而是 A 的边际成本已经失控：`bindEvents` 9,806 行意味着任何 UI 改动都要在同一个函数里做手术，性能优化（去掉 WebView）也会被现有 `warm_pool` 假设牵扯 —— 那是给 6 个 provider 设计的通用机制，对单 provider 是纯负担。

**唯一要守住的原则：协议层只移植、不重写。** 那是逆向出来的资产，重写等于重踩一遍坑。

---

## 三、范围（明确砍掉什么）

**做**：账号增删改、Cookie 导入（批量）、一次性 WebView 登录、账号状态与额度、单账号聊天（流式）、会话历史、每账号独立代理、导出/导入备份、崩溃日志。

**不做**（写进 README 的"非目标"，防止范围蔓延）：

- 群聊 / 多 agent 编排 / 任务委托
- MCP、电脑操作（截图、键鼠）、笔记、文档解析、PDF
- 云同步服务、自建 relay、sing-box
- 其他 provider（cue / hark / dot / xiaodou / grok / instinct / custom）
- 移动端

每加一项，代码预算就多 1,500~3,000 行 —— 这是这个方案的硬约束，不是建议。

---

## 四、架构

```
┌──────────────── macOS 窗口（单个 WebView，TS ≈ 2,000 行）────────────────┐
│  左：账号列表（虚拟滚动，状态灯/额度条）   右：聊天（增量 DOM，流式追加）  │
└───────────────────────────┬────────────────────────────────────────────┘
                            │ 12 个 IPC 命令 + 3 个事件
┌───────────────────────────▼────────────────────────────────────────────┐
│ core（Rust ≈ 4,800 行）                                                 │
│  AccountRegistry  Arc<RwLock<Vec<Account>>>                             │
│  ├─ StatusScheduler  单 tick(1s)，额度轮询 10min/账号，失败指数退避      │
│  ├─ ConnPool         每账号 ≤1 条 Noise WS，LRU 上限 3，空闲 5min 断开   │
│  └─ Store            SQLite WAL：accounts / messages / settings          │
│        cookies 用 Keychain 派生密钥 AES-256-GCM 字段级加密               │
└───────────────────────────┬────────────────────────────────────────────┘
                            │
        muse 协议（移植）：endpoints / auth / status / noise / upload / events
```

### 关键设计决策

1. **无 WebView 常驻**：账号 = 一行 SQLite + 一个 cookie 字符串 + 按需建立的 WS 连接。登录才开 WebView，读完 cookie 立刻销毁（`login_window` 单独一个 WebViewWindow，登录成功 → 取 cookie → `close()`）。
2. **不做连接池：按轮建连 + 同账号串行锁**（与现有实现一致 —— `send_muse_protocol` 每次 `connect_muse_noise` 新建连接）。理由：一轮对话要几秒到几十秒，握手 150~300ms 只占 1~5%，而池会引入状态机、空闲回收、代理切换失效三类 bug。**只有当实测建连 > 600ms 或用户体感明显时才引入池**（那时再花 1 天，功能不变）。账号切换 = 重新握手，感知 ≈ 300ms，UI 用缓存历史保证"瞬时切过去"。
   保留两个可调参数即可：`max_concurrent_sends`（默认 1，A2 通过可放宽到 2）、`poll_jitter_ms`（默认 ±20%）。
3. **单定时器**：不要"每账号一个 `setInterval`"。一个 1 秒 tick 的调度器统一驱动额度刷新、重连、超时，避免 N 个 timer 唤醒 CPU。
4. **增量渲染**：流式 delta 只 `append` 到当前消息节点，不重绘列表。现有 app 的 `renderGroupMessagesHtml` 整块重写 + 9,806 行事件委托，是最贵的模式。
5. **命令面收敛到 12 个**：`account_list / add / remove / update / import_cookies / status_refresh / chat_send / chat_history / chat_cancel / settings_get / settings_set / export`；事件只有 `chat_delta / chat_done / account_status`。对比现有 158 个，命令越少，跨层契约越稳。
6. **端点单一真相**：`MUSE_ORIGIN`、`DEFAULT_MUSE_NOISE_WS`、`DEFAULT_MUSE_SUB_ACTION_ID`、Noise 模式串全部收进 `muse/endpoints.rs`，上游改版只改这一个文件（现在散在 `protocol_muse.rs` 常量区 + 运行时探测，两处不一致就会踩坑）。

### 数据模型（3 张表足够）

```sql
CREATE TABLE accounts (
  id TEXT PRIMARY KEY,            -- uuid
  alias TEXT NOT NULL,
  cookie_enc BLOB NOT NULL,       -- AES-256-GCM(Keychain key)
  proxy_url TEXT,
  auth_state TEXT NOT NULL,       -- ok | expired | banned | unknown
  quota_used INTEGER, quota_total INTEGER, quota_reset_at INTEGER,
  last_checked_at INTEGER,
  created_at INTEGER NOT NULL
);
CREATE TABLE messages (
  id TEXT PRIMARY KEY, account_id TEXT NOT NULL, thread_id TEXT NOT NULL,
  role TEXT NOT NULL, content TEXT NOT NULL, created_at INTEGER NOT NULL
);
CREATE INDEX idx_msg ON messages(account_id, thread_id, created_at);
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
```

对比现有实现：`payload TEXT` + `WITHOUT ROWID` 全 JSON blob，导致必须全表反序列化、迁移逻辑膨胀到 1,595 行（`storage.rs:1876 migrate_from_value`）。这里直接给高频字段建列，迁移用 `user_version` + 每版本一个 ≤100 行的小函数。

---

## 五、代码预算（硬上限，超了就砍功能）

| 模块 | 行数上限 | 内容 | 来源 |
|---|---|---|---|
| `muse/auth.rs` + `status.rs` | 700 | 登录态检查、额度解析、缓存失效 | 移植 `protocol_muse.rs:305-700` |
| `muse/noise.rs` + `pb.rs` | 1,100 | Noise_XX 握手、帧编解码、重连 | 移植 `:904-1760`、`:2263-2400` |
| `muse/upload.rs` | 350 | 分片上传、内联图片阈值 | 移植 `:1913-2260` |
| `muse/event.rs` + `send.rs` | 450 | 事件流 → 增量回调、取消 | 移植 `:5310-5360` + 事件分支 |
| `muse/endpoints.rs` | 80 | 所有上游常量/路径 | 新增 |
| `net/connect.rs` | 250 | SOCKS5/HTTP CONNECT 建 TCP（reqwest 自带 HTTP 代理） | 裁剪 `proxy_bridge.rs:1302` |
| `store/db.rs` + `crypto.rs` | 550 | SQLite、迁移、Keychain 加密 | 重写 |
| `core/registry.rs` | 450 | 账号 CRUD、状态机 | 重写 |
| `core/scheduler.rs` | 250 | 单 tick 调度、退避、重连 | 重写 |
| `core/chat.rs` | 400 | 发送编排、流式转发、历史 | 重写 |
| `commands.rs` + `lib.rs` | 350 | 12 个 command、事件、窗口 | 重写 |
| **Rust 合计** | **≈ 4,980** | | |
| `ui/main.ts` + `api.ts` + `state.ts` | 700 | 入口、IPC 封装、状态 | 重写 |
| `ui/accounts.ts` | 400 | 列表、虚拟滚动、额度条 | 重写 |
| `ui/chat.ts` | 500 | 流式渲染、Markdown 轻量、代码块 | 重写 |
| `ui/settings.ts` + `login.ts` | 350 | 设置、代理、导入导出 | 重写 |
| `styles.css` | 600 | 单文件（现 15,084 行） | 重写 |
| **TS 合计** | **≈ 2,550** | | |
| **总计** | **≈ 7,500** | 现有 15 万 → **-95%** | |

**依赖清单（只此 12 个）**：`tauri`、`serde`、`serde_json`、`tokio`、`reqwest(socks)`、`tokio-tungstenite`、`snow`、`sha2`、`base64`、`uuid`、`rusqlite(bundled)`、`url`。刻意不含：`xcap`、`enigo`、`zip`、`calamine`、`pdfjs`、`sing-box`、`quick-xml`、`tauri-plugin-*`（除 `log`/`single-instance`）。

---

## 六、性能目标（全部可测，写进 CI 与发布检查）

| 指标 | 目标 | 测法 |
|---|---|---|
| 冷启动 → 可交互 | ≤ 1.2s（M1） | `os_signpost` / 手测三次取中位 |
| 5 账号（1 活跃）常驻内存 | ≤ 120MB | Activity Monitor 只看主进程 + WebContent |
| 账号切换（含握手） | ≤ 350ms | 从点击到发出首条消息 |
| 首 token 延迟 | ≤ 900ms（不含上游排队） | 协议层打点 |
| 空闲 CPU | ≤ 0.5% | `powermetrics` 采样 60s |
| 包体（dmg） | ≤ 14MB | `du -h` |
| 安装后占用 | ≤ 40MB | `du -sh *.app` |
| 40 账号列表滚动 | 58~60fps | Safari 时间线 |

> 说明：现有 app 的内存没有基线数据（本次无法在真机跑 GUI），WebView 单实例 120~250MB 是经验值，**Task 5 必须用 Instruments 实测并记录**，不要拿估算当结论。

关键优化点（按收益排序）：① 去掉常驻 WebView（单项最大收益）；② 单定时器替代多 timer；③ 消息增量渲染；④ 列表虚拟滚动；⑤ `rusqlite` 预编译语句 + WAL（不每次开连接）；⑥ 前端零框架、CSS 单文件、`pdfjs` 这类永远不进来。

---

## 七、分阶段计划（含版本号、验收、回滚）

| 阶段 | 版本 | 内容 | 工时 | 验收（全部可执行） |
|---|---|---|---|---|
| **Task -1** 单账号验证 | — | 按第零节 A1~A4 用现有账号实测（A3 跨账号版可选） | 0.5d | A1~A4 结论写入 README，确定 `max_concurrent_sends` 取值 |
| **Task 0** 决策与基线 | `v0.0.1` | 建 repo（`muse-manager`）、Tauri 骨架、12 依赖、CI（typecheck+clippy+test）、录制 5 条脱敏协议帧做 fixture | 0.5d | `pnpm tauri dev` 出空窗口；CI 三绿；fixture 可复放；V2~V6 结论写入 README |
| **Task 1** 协议内核 | `v0.1.0` | 移植 auth/status/noise/pb/send；CLI 子命令 `muse send --cookie ... --prompt ...` 流式打印 | 3d | 真实账号发一条消息，流式输出到 stdout；`auth_check` 断言 |
| **Task 2** 多账号与存储 | `v0.2.0` | SQLite 3 表、Keychain 加密、5 账号轮转与同账号串行锁、额度轮询与退避、**缓存按 account_id 分片** | 3d | 5 账号各发 20 条失败率 0；改一个账号 cookie 后其余账号 `creds hit` 仍为热缓存；DB 中 `strings` 搜不到 cookie 明文 |
| **Task 3** UI | `v0.3.0` | 账号列表（虚拟滚动）、聊天流式、状态灯与额度条、错误态 | 4d | 40 账号列表 60fps；断网→提示→自动重连 |
| **Task 4** 登录与代理 | `v0.4.0` | 一次性登录窗口 + cookie 提取、批量导入 CSV、每账号代理（SOCKS5/HTTP）、代理连通性测试 | 2d | 新账号从登录到可发消息 ≤ 60s；代理断则降级直连并提示 |
| **Task 5** 性能与打包 | `v0.9.0` | Instruments 实测、去掉热路径分配、universal dmg、签名+公证、崩溃日志 | 2d | 八项指标全部达标；`spctl -a -vv` 通过 |
| **Task 6** 维护体系 | `v1.0.0` | 端点探针、契约测试、回归清单、更新器、发布流程 | 1d | 见第九节 checklist 全部可跑 |

合计 **15.5 人日**；有 AI 辅助 + 协议层直接移植，实际约 **8~10 个工作日**。

每阶段的回滚方式：Task 1~2 只影响 CLI，回滚成本为零；Task 3 起每个版本打 tag 并保留上一版 dmg。

---

## 八、打包与分发（这是现有工程最大的缺口）

现状：CI 出 dmg 但**无签名、无公证、无更新器**。macOS 14+ 上未签名 app 首次打开会被 Gatekeeper 直接拦（"已损坏，无法打开"），发给他人等于不可用。

### 两条路径，按是否有 Apple 开发者账号选

**路径 1（有账号，$99/年，推荐给真实分发）**

1. `bundle.macOS.signingIdentity` = "Developer ID Application: ..."；CI secrets：`APPLE_CERTIFICATE`(.p12 base64)、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_ID`、`APPLE_PASSWORD`(app-specific)、`APPLE_TEAM_ID`
2. `hardenedRuntime: true`，entitlements 只开 `com.apple.security.network.client`（WKWebView 登录需要）
3. 公证：`xcrun notarytool submit --wait` + `xcrun stapler staple`
4. 验证：`spctl -a -vv MuseManager.app` 必须 `accepted / source=Notarized Developer ID`

**路径 2（无账号，自用/内测）**

`codesign --deep --force --sign - MuseManager.app`（ad-hoc）+ 文档告知"右键 → 打开"，或 `xattr -dr com.apple.quarantine`。**不要**在 README 里写"如果打不开就关掉 Gatekeeper"这类全局降级指引。

### 构建矩阵

```yaml
# 关键片段
- targets: universal-apple-darwin   # aarch64 + x86_64 一次产出
  bundles: dmg
  minimumSystemVersion: "13.0"      # 比现有的 14.0 宽一档，覆盖 Intel 老机器
```

产物命名：`MuseManager-{version}-universal.dmg`；`dmg` 内附 `Applications` 快捷方式（Tauri 默认已做，但需确认 `bundle.macOS.dmg` 配置）。

更新器（Task 6，可选）：`tauri-plugin-updater` + 静态 `latest.json` 放 GitHub Release，签名用 `TAURI_SIGNING_PRIVATE_KEY`。**不上自动静默更新**，改为启动时提示一次，避免逆向协议被上游封时自动推送坏版本。

---

## 九、维护方案（这才是长期成本）

### 9.1 协议是唯一会坏的地方，围绕它建防线

| 风险 | 具体表现 | 对策 |
|---|---|---|
| 端点变更 | `DEFAULT_MUSE_NOISE_WS`、`/api/auth/check`、sub action id 变了 | 全部收进 `endpoints.rs`；启动时三探针（auth/creds/WS 握手）失败即降级为"协议可能已更新"，禁止崩溃 |
| Noise 模式或帧格式变 | 握手成功但解不出帧 | 保留 5 条 fixture 做 golden test，改协议后先跑 fixture |
| 风控 | 多账号同 IP 被限流/封号 | 每账号可配代理；请求节流（同账号 1 并发）；不做 UA 伪造（更可疑）；状态机加 `banned` 态并提示 |
| 逆向失效（最坏） | 上游改整套网关 | 保留"回退 WebView 模式"开关：每账号可切到嵌入 WebView 发送（复用现有思路），代码量 +600 行，作为逃生舱而非主路径 |

### 9.2 质量闸门（从第一天就有，别等到 15 万行再补）

- `cargo fmt --check` + `cargo clippy -- -D warnings`（新仓库起步就零警告，做得到）
- `tsc --noEmit` + ESLint 两条核心规则（`no-floating-promises`、`no-unused-vars`）
- `cargo test`：协议 fixture、DB 迁移、加密往返、重连退避四组，目标 ≥ 30 用例
- CI 三绿才允许打 tag

### 9.3 版本与发布节奏

- 语义化版本；`0.x` 阶段每两周一个 minor（协议修复走 patch，当天发）
- 发布前跑**回归清单 9 项**：登录→发消息→流式→取消→断网重连→切代理→额度刷新→导出备份→重启恢复
- 依赖升级每季度一次，锁 `patch` 级别；`snow`、`tokio-tungstenite` 这类协议相关依赖只看安全公告，不追新

### 9.4 可观测性

- `tauri-plugin-log` 写 `~/Library/Logs/MuseManager/`，7 天轮转，**cookie/token 一律脱敏为前 6 位**
- 崩溃：`panic = "abort"` 会丢失信息，改为在 `setup` 里装 `std::panic::set_hook` 写文件
- 每账号状态机事件打点（connect/handshake/send/first-token/done/error），用于定位"是网络还是上游"

---

## 十、风险与前置条件

| 风险 | 等级 | 处理 |
|---|---|---|
| **服务端同账号/同 IP 只允许单会话（A3 失败）** | 中 | 不阻塞项目：改为切换式（1 活跃 + 重连），代码更少；并发仅作为后续优化 |
| 同 IP 多账号被风控关联 | 中（账号风险） | 每账号可配独立出口代理（现成能力）；使用说明写清"1 账号 1 IP"更稳；不做 IP 轮换绕过 |
| 多账号自动化可能违反 Muse 服务条款 | **高（法律/账号）** | 上线前自行评估 ToS；不做批量注册、不做绕过风控、不对外宣称"官方支持" |
| 协议逆向随时可能失效 | 高 | 端点集中 + 探针 + fixture + WebView 逃生舱 |
| Apple 公证需付费账号 | 中 | 双路径（第八节），自用走 ad-hoc |
| 一人维护，UI 又回到巨石 | 中 | 代码预算写进 README，PR 模板强制勾选"是否超预算"；单文件 > 800 行 CI 报警 |
| 无设计稿导致返工 | 低 | Task 3 前定 3 屏静态稿（列表/聊天/设置），不做主题系统 |

---

## 十一、立即下一步

**第 0 步（今天，30 分钟）：用你现有的 1 个账号跑第零节 A1、A2、A4**（A3 只需在无痕窗口再登录一次，也不用新账号）。这一步不改代码，只决定 `max_concurrent_sends` 取 1 还是 2，以及缓存键必须改成 `account_id`。

拿到结论后的 Task 0 五动作：

1. `mkdir muse-manager && pnpm create tauri-app`（vanilla-ts 模板），删掉示例代码
2. 写 `Cargo.toml` 12 个依赖 + `rustfmt.toml` + `clippy` 零警告基线
3. 从「叠号」`cp protocol_muse.rs protocol_client.rs`，先只保留 `auth_check` 与 `fetch_account_status`，其余用 `#[allow(dead_code)]` 暂存，逐步裁剪（**不要一次删干净，容易删断依赖**）；同时修掉 `invalidate_account_caches` 的全表清除
4. 录 5 条真实帧（脱敏 cookie）存 `tests/fixtures/`，写第一个 golden test
5. CI：`fmt + clippy + tsc + test` 四步，先在私有仓库跑通再迁

完成这 5 步即可进入 Task 1，此时你手上有一个能编译、有测试、零警告的空壳，且协议层已在手 —— 后面每一步都是增量，不是重构。
