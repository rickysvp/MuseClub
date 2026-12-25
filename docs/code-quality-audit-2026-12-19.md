# 代码质量检测报告

**项目**：multi-agent-account-manager v0.9.0（Tauri 2 + TypeScript + Rust）
**检测时间**：2026-12-19
**检测环境**：macOS（本地），Node v22.23.2 / tsc 5.9.3 / cargo 1.100.1 / clippy 0.1.100
**检测方式**：真实执行类型检查、Clippy 静态分析、单元测试，并对结构、重复度、安全性做量化统计（非抽样肉眼评审）

---

## 一、结论

**综合评分：65 / 100 —— 可交付、能跑通，但结构性技术债已经进入"改一处、炸一片"的区间。**

强项很明确：Rust 侧 163 个单测全绿、Clippy 零 error、TS 在 `strict` + `noUnusedLocals` 下零报错、Tauri capability 按 webview 最小授权。这说明作者对"代码要能编译、要能自证"是有纪律的。

短板集中在三处，且都是**越晚改越贵**的类型：

1. **单文件巨石化**：`src/main.ts` 27,420 行，其中 `bindEvents()` 一个函数 9,806 行。
2. **质量闸门缺失**：没有 ESLint / Prettier / rustfmt 配置，CI 只打包不校验，`tsc` 和 `clippy` 从未被流水线拦住。
3. **敏感数据落盘未加密**：`accounts.db` 中账号 payload（含 `raw_cookies`）为明文 JSON。

---

## 二、实测结果（可复现）

| 检查项 | 命令 | 结果 |
|---|---|---|
| TypeScript 类型检查 | `npx tsc --noEmit` | **0 error**（strict 模式，309 个顶层函数） |
| Rust 静态分析 | `cargo clippy --all-targets -- -W clippy::all` | **0 error / 123 warning** |
| Rust 单元测试 | `cargo test --lib` | **163 passed / 0 failed**（2.12s） |
| CF 同步服务测试 | `node --test tests/sync-hub.test.mjs` | **3 passed / 0 failed** |
| 前端测试 | — | **0 个测试文件** |

### 代码规模

| 模块 | 行数 | 说明 |
|---|---|---|
| `src/`（前端） | 46,432 | 其中 `main.ts` 27,420、`styles.css` 15,084 |
| `src-tauri/src/` | 104,193 | 1,887 个函数 |
| `sync-server/src/` | 1,393 | 自建同步服务 |
| `sync-server-cf/src/` | 984 | Cloudflare Worker |
| `relay-worker/src/` | 379 | 中转 |

---

## 三、问题清单

### P0 — 阻断维护，必须处理

**P0-1 前端单文件 27,420 行，事件绑定函数 9,806 行**

- 位置：`src/main.ts:16031` `bindEvents()`（9,806 行）、`src/main.ts:7392` `renderModal()`（3,776 行）
- 数据：`main.ts` 占前端总代码 59%；309 个顶层函数同处一个模块；`querySelector/getElementById` 调用 736 处、事件监听 696 处
- 影响：`bindEvents` 承载全应用交互逻辑，任何新增按钮都要改这个函数；Git 冲突率高、IDE 卡顿、无法按功能拆测。它是目前一切"改完这个坏了那个"的根因。
- 建议：按现有二级分区（chats / contacts / group / proxy / direct / modal）拆成 `src/features/*`，先只做**物理拆分**（函数搬到新文件 + index 汇总导出），不改逻辑，用一轮回归验证；`bindEvents` 按区块拆成 `bindChatEvents / bindGroupEvents / bindProxyEvents...`，目标单文件 ≤ 800 行、单函数 ≤ 200 行。

**P0-2 没有任何代码规范 / 质量闸门**

- 证据：仓库根目录无 `.eslintrc*` / `prettier.config.*` / `rustfmt.toml` / `.editorconfig`；`.github/workflows/` 仅 `release.yml`（打包）与 `sync-server-docker.yml`，**无 lint、无 typecheck、无 test 步骤**
- 影响：本次检测发现的 123 条 Clippy 警告、`main.ts` 里 1,885 行硬编码中文，都是"没人拦"的必然结果；回归只能靠人工点。
- 建议：Task 1 —— 加 `rustfmt.toml` + `npm run lint`（ESLint flat config，先只开 `no-unused-vars`/`no-floating-promises` 两条），CI 增加 `tsc --noEmit` + `cargo clippy -- -D warnings` 的独立 job（先允许失败，给 2 周清理期再转阻断）。

### P1 — 安全与稳定性

**P1-1 账号凭证本地明文存储**

- 位置：`src-tauri/src/storage/database.rs:57` 建表逻辑，所有业务表统一 `payload TEXT NOT NULL`；`src-tauri/src/storage.rs:706` `raw_cookies: String` 通过 `accounts` 表序列化成 JSON 落盘（`accounts.db`）
- 现状：`sync_bundle.rs` 与 `self_hosted_sync.rs` 的云同步包确实用了 PBKDF2 + AES-256-GCM（这块做得好），但**本地库是裸的**
- 影响：多账号工具的库文件里保存着各平台登录态 cookie/token，任何能读用户目录的进程（或误传的 `accounts.db` 备份）即可完全接管账号
- 建议：本地库用 macOS Keychain / Windows DPAPI 派生的密钥做字段级加密（至少加密 `accounts.raw_cookies`），并把 `accounts.db` 文件权限收紧到 `0600`

**P1-2 101 处 `unsafe`，零条 `SAFETY` 注释**

- 位置：`src-tauri/src/platform.rs` 98 处（Win32 `CommandLineToArgvW`/`LocalFree`、macOS `with_webview` 闭包、Objective-C `unsafe impl`），`singbox_mobile.rs` 6 处，`desktop_tools.rs` 5 处
- 影响：跨平台 FFI 是崩溃与 UB 的高发区，且这部分代码无法靠单测覆盖（163 个测试一个都没碰到 `unsafe`）；没有 SAFETY 注释，未来任何重构都在盲改
- 建议：给每个 `unsafe` 块补 `// SAFETY: 前置条件 + 生命周期依据`；把裸指针解引用与 `NSObject` 代理拆进独立的 `platform/ffi_*.rs`，加 `#![deny(unsafe_op_in_unsafe_fn)]`

**P1-3 巨型函数堆积，最长 1,595 行**

- 数据：Rust 侧 1,887 个函数中，15 个 > 500 行、75 个 > 200 行；34 个文件 > 1,000 行
- Top：`storage.rs:1876 migrate_from_value`（1,595）、`session_manager/cloud_sync.rs:343 apply_sync_bundle`（1,018）、`session_manager/direct_chat.rs:2028 dispatch_direct_turn_with_brain_targets`（990）、`webview_scripts.rs:3718 build_group_poll_js`（970）、`cloud_sync.rs:2719 apply_self_hosted_sync_events`（833）
- 影响：`migrate_from_value` 把整份数据的 v1→vN 迁移塞进一个函数，任何新增字段都要在此处加分支，是升级丢数据的最大风险点
- 建议：迁移逻辑改为"每版本一个 `migrate_vN_to_vN1` 小函数 + 顺序执行表"，单步 ≤ 100 行，并补"旧版本样本 → 新版本断言"的测试

**P1-4 前端零测试**

- 现状：27,420 行 UI 逻辑（含消息渲染、群聊编排、代理轮换状态机）没有任何自动化测试；`cargo test` 的 163 个用例全在 Rust 侧
- 影响：P0-1 的重构没有安全网，等于不能动手
- 建议：先补 10~15 个纯函数单测（各类 `render*Html` 的转义与分支、状态 diff），用 Vitest + jsdom，成本一天，收益是后续拆分敢动

### P2 — 债务与细节

| 编号 | 问题 | 数据 / 位置 | 建议 |
|---|---|---|---|
| P2-1 | Clippy 123 条警告 | 37 条 `too_many_arguments`（最多一个函数 25 个参数）、12 条复杂类型、9 条多余 `return`、5 条 `if` 分支相同、6 处死代码 | 先修 5 条"分支相同"（多半是真 bug），再把 25 参数函数改成传结构体 |
| P2-2 | 跨文件重复代码 | 106 处 ≥12 行的重复块；最重：`singbox_mobile.rs` ↔ `singbox_sidecar.rs` 约 168 行、`accounts_proxy.rs` ↔ `notes_desktop_tools.rs` 144 行、`bridges_im.rs` ↔ `direct_chat.rs` 132 行 | 抽 `singbox_common`、`webview_turn_common` 两个共享模块 |
| P2-3 | `Mutex::lock().unwrap()` 中毒风险 | 非测试代码 155 处 `unwrap()`，其中 `platform.rs` 55 处、`proxy_bridge.rs` 50 处，绝大多数是 `.lock().unwrap()` | 统一改用 `unwrap_or_else(\|e\| e.into_inner())` 或封一个 `lock_ok()` 帮助函数，消除级联 panic |
| P2-4 | 存储层全 JSON blob | `database.rs:58` 所有表统一 `payload TEXT` + `WITHOUT ROWID`，导致查询必须全表反序列化，迁移逻辑膨胀到 1,595 行 | 中期把 `accounts`/`messages` 的高频字段（provider、状态、时间戳）提为真实列，其余仍走 JSON |
| P2-5 | i18n 双轨 | `main.ts` 有 1,885 行含中文字面量，而 `locales/en.ts` 只有 1,761 个词条；如 `main.ts:265` "跟随系统""纽约" 直接硬编码 | 统一走 `t()`；加一条 CI 检查：`main.ts` 出现 CJK 即警告（注释除外） |
| P2-6 | 死代码标记 | `#[allow(dead_code)]` 107 处 + clippy 6 处 `never used`（`im_channel.rs:1068`、`storage.rs:586/604/703/711/723` 等未构造结构体） | 删除或补 `_` 前缀说明保留原因，否则真死代码永远查不出来 |
| P2-7 | 仓库卫生 | `src-tauri/Cargo.toml` 有未提交改动（dev/release profile 瘦身）+ 残留 `Cargo.toml.bak-20261218-2149`；`tauri-plugin-account-session` 被 clippy 报为 unused dependency | 删 `.bak`，确认 plugin 是否真未使用，一并提交 |
| P2-8 | innerHTML 渲染路径 | 16 处 `innerHTML =`；已有 `escapeHtml()`（`i18n.ts`）且大部分模板已转义，属于"防御性正确"而非漏洞 | 保持现有转义规范，新增渲染函数必须走 `escapeHtml`，可在 ESLint 加自定义规则防回退 |

---

## 四、修复路线（建议按此顺序）

| 阶段 | 内容 | 预估 | 验收标准 |
|---|---|---|---|
| **Task 1** | 建闸门：rustfmt + ESLint（2 条规则）+ CI 增加 typecheck / clippy 两个 job（告警不阻断） | 0.5 天 | `git push` 后 Actions 能看到检查结果 |
| **Task 2** | 拆 `main.ts`：先物理拆模块，再拆 `bindEvents`，全程不改逻辑 | 2~3 天 | `main.ts` < 1,000 行，单函数 < 200 行，功能回归通过 |
| **Task 3** | 补测试与安全：Vitest 覆盖渲染函数 + `raw_cookies` 字段加密 + 101 处 SAFETY 注释 | 2 天 | 前端 ≥ 15 个用例；库文件用 `strings` 搜不到 cookie 明文 |
| **Task 4** | 清债务：Clippy 警告降到 ≤30、抽取重复模块、迁移函数拆分、CI 转阻断 | 3~4 天 | `clippy -D warnings` 通过 |

---

## 五、指标总表

| 维度 | 评分 | 依据 |
|---|---|---|
| 编译与类型安全 | 90 | tsc strict 0 error；clippy 0 error |
| 测试 | 55 | Rust 163 通过；前端 0；`unsafe` 区无覆盖 |
| 结构可维护性 | 45 | 34 个千行文件；最长函数 1,595 行；`bindEvents` 9,806 行 |
| 工程规范 | 40 | 无 lint/format 配置；CI 无质量门禁；106 处重复块 |
| 安全 | 50 | 凭证明文落盘；101 处 unsafe 无 SAFETY；capability 最小授权（加分项） |
| 文档与交付 | 85 | README 46KB + 英文版；发布流水线覆盖 macOS/Windows/Linux/Android |

> 说明：本次未编译 `sync-server`（独立 Cargo 工程，1,393 行）与 `relay-worker`，其质量结论仅基于代码统计，未做动态验证。
