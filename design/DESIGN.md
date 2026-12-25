# Muse Club — 视觉与交互基准（v7：原生 macOS 材质与层次）

本文件与 `design/mac-v7-dark.html`、`design/mac-v7-light.html` 是**唯一视觉真源**（预览 `docs/acceptance/v7-*.png`）。
实现按 mock 逐像素移植：结构与 CSS 全部照抄（含 token）；`design/mock-v5-*.html`、`mock-dark.html`、`mock-light.html`
以及 v5/v6 的数值口径**全部作废，不再引用**。

## 一句话风格

原生 macOS 应用的材质与层次：三层明度表面（page < bg < panel-2）、发丝 1px 分割、顶部 overlay 标题栏、
圆角三档、带绿黑相的柔和投影、单点荧光绿。像一支系统自带的桌面工具，不像网页套壳的后台。

## 窗口与总框

- **1180×780**，min **1024×680**；`titleBarStyle: Overlay` + `hiddenTitle`，红绿灯由**系统**画（webview 侧不渲染 `.lights`，
  `.bar` 用 `padding-left:76px` 为红绿灯让位，比 mock 的品牌块起点右移约 7px —— 唯一允许与 mock 不同的偏差）。
- `.win`：`--r-shell:12`、`border:1px var(--line)`、`box-shadow: var(--shadow-win), inset 0 1px 0 var(--inset-hi)`；
  真窗口 `transparent:true` + `body{background:transparent}`，圆角/描边由 `.win` 自绘（截图 PNG 带 alpha）。
- **顶栏 `.bar` 52px 横跨三栏**（`grid-template-columns:232px 268px 1fr; grid-template-rows:52px 1fr`，`.bar{grid-column:1/4}`）：
  底边 1px `--line` + `--sheen-bar`。内容：**品牌锁形** = 22px 圆角 6 的 `--mark-grad` 方块 + 深色小写 `m`（13/800）
  → `MUSE CLUB`（11/700、字距 .15em，`CLUB` 用 `--ink-3`）→ 右侧 `直连 · <egressIp>` 胶囊（24px 高、`--r-pill`、
  1px `--line-2`、10px、前缀 4px 绿点 + 3px 光晕 `--up-halo`）→ 设置图标按钮 26px（Phosphor regular）。
- 三栏 `232px / 268px / 1fr`，栏间 1px `--line`；`.side` / `.list` / `.main` 各自 `min-height:0` + 独立滚动。

## Token（`src/styles.css` 的 `:root` / `[data-theme="light"]`，规则里零裸 hex）

| 组 | 深色 | 浅色 |
|---|---|---|
| page / bg / panel-2 | `#0e1110` / `#151917` / `#1c211e` | `#eef0e9` / `#fbfcf7` / `#eff1e9` |
| line / line-2 | `rgba(255,255,255,.07)` / `.11` | `rgba(22,32,18,.09)` / `.14` |
| ink-1 / ink-2 / ink-3 | `#edf1ea` / `#b3bcb2` / `#87928a` | `#14180f` / `#454c3f` / `#6d7566` |
| accent / accent-text / on-accent | `#c6f24e` / `#c6f24e` / `#0f1409` | `#b6e817` / `#5d7c07` / `#151a08` |
| accent-soft / glow / up | `.13` / `.30` / `#3fcb86` | `rgba(120,160,20,.14)` / — / `#3fcb86` |
| danger / warn | `#ff6b60` / `#f0bd4f` | `#c0392b` / `#9a6b0c` |

- **圆角三档**：`--r-shell 12` / `--r-card 10` / `--r-ctl 7`，胶囊 `--r-pill 999`。**不许全站一个圆角**。
- **阴影两套**：`--shadow-card`（三层，带绿黑相，用于账号卡/输入卡/图卡/弹层）、`--shadow-win`（两层，窗口）。
- **材质令牌**：`--inset-hi`、`--sheen-bar`、`--sheen-side`（深色侧栏 `linear-gradient(180deg,rgba(255,255,255,.022),transparent 40%)` 叠 `--bg`；浅色侧栏直接 `--panel-2`）、
  `--acct-grad`（170° `rgba(255,255,255,.045)→.008`；浅色 `#fff→#f9faf3`）、`--mark-grad`、`--meter-grad`（`#a9e015→--accent`）、
  `--send-grad`、`--btn-shadow`、`--on-ring` / `--on-halo`（选中卡）、`--focus-ring`、`--hover-lift`、`--scrim`。
- **层次靠明度**（page < bg < panel-2），深色**不用黑边**做分割，只用发丝线与影。
- 字阶：9（大写小标签/mono 元信息）/ 9.5 / 10 / 10.5 / 11 / 12.5 / 13 / 13.5（正文）/ 14（额度）/ 14.5（主区标题）。
  数字一律 `tabular-nums`；时间、IP、条数、百分比、键帽走 `--mono`。

## 侧栏 232（`aside.side`）

自上而下：**段头 → 账号卡堆叠 → 状态三行 → `flex:1` 空白 → `.foot` 底部固定区**。

- `账 号` 段头：9.5/600、字距 .13em、`--ink-3`，右侧 mono 计数两位补零（`01`/`02`）。
- **账号卡 `.acct`**（`--r-card`、1px `--line`、`--acct-grad`、`--shadow-card`，实测 84 高）四行：
  1. `.r1`：名字 13/600 + 5px 绿点（3px 光晕）+ 右上额度 `.quota`（**mono 14/500**，`%` 9px `--ink-3`，`5%`）；
  2. `.meter` 3px 满宽（轨道 `--line-2`，填充 `--meter-grad` + `0 0 8px var(--glow)`，宽 = 上游 `percentUsed`；无百分比整条不渲染）；
  3. `.r2`：`直连` tag + 本机实测出口 IP + 右侧 `编辑`；
  4. `.r3`：`免费版 · 12/29 重置`（套餐 span、日期 b，语义不可写反）。
  选中卡 `.on`：边框 `--on-ring` + `--on-halo` 绿晕影。
- **状态三行 `.stats`**（23px 行高、10px；值右对齐，数值 mono）——**必须真实**：`会话` = 当前账号 threads 条数、
  `待审批` = approvals 条数、`上次同步` = 最近一次 `loadThreads` 成功时间（<45s「刚刚」、<1h「N 分钟前」、否则 `MM-DD HH:MM`；无值 `—`）。
  `paintStats()` 由 `renderThreads()` 与 `refreshApprovals()` 各调一次，**不许停在首帧**。
- 底部固定区 `.foot`（`border-top:1px --line`、`flex:0 0 auto`、实测 231×113）：`+ 登录账号` 34px（荧光色 `#btn-login`，`<a>` 且拦默认跳转）
  → `同步会话 ⌘R` 32px（真跑 `loadThreads`+`refreshStatus`）→ `设置 ⌘,` 32px。**1024×680 下三项必须完整可见且贴底**。
- 头像规则（硬要求，沿用）：只有拿到真实头像文件才渲染 `<img>`；三条路都没有 → **什么都不画**（无方块/字母/渐变占位）。

**数据语义**：额度是 per-account。`Registry` 持 `HashMap<account_id, QuotaState{percent, resets_at, tier, …}>`，
探测结果只写进那一个账号的格子（`refresh_status` → `put_quota`），前端 `quota_states` 按 `accountId` 对齐渲染；
探测闸门 `Semaphore::new(1)` 串行化，避免同出口并发打上游。

## 会话列 268（`section.list`）

- 搜索框 30px（`--panel-2`、`--r-ctl`、左 magnifying-glass 15px、右 `⌘F` 键帽 9px）；focus 时边框 `--focus-ring` 且背景透明。
- 会话行 `.th` **34px**、`--r-ctl`、12.5px：`.t` 省略号 + `.badge`（`主`/`分支`/条数，1px 边框、3px 圆角 chip）
  + `.unread`（荧光底 + 近黑字 9px mono）；选中 `.on` = `--accent-soft` 底 + 左侧 2px 荧光条（上下各缩 9px）+ 600。
- 分支行 `.th.branch`：左缩进 20px + 左侧 1px `--line-2` 竖线。
- 默认会话（`default`）永远排第一，条数走 `.badge`。
- **列内独立滚动**：`.list` 是 `display:flex; flex-direction:column`，`.searchwrap` `flex:0 0 auto`（搜索框不动），
  `#thread-list.threads` `flex:1; min-height:0; overflow-y:auto` —— 会话变多时只滚这一列。
- **归档行 `.th.archive`**：默认显示（用户明确「都要显示」），标题 `--ink-3`、`归档` chip 用虚线描边，
  排序上整体沉到最末（`pinned` 优先 → 非归档在前 → `lastAt` 降序）。点击照常打开，空态文案说明「上游原有消息不回填」。

### 会话列表取数（全量，v8）

上游 `/api/session/list` **没有分页参数**：`?limit/offset/cursor/page/before/include_archived` 全部返回与无参字节相同的响应，
顶层只有 `{ok, result:{sessions}}`，无 `total / has_more / next_cursor`。网页端也不翻页，它发两次（chunk `0_49wqtium4po.js`）：
`sessions.list` 带 `{include_peer_sidechats:true}`，以及 `{include_peer_sidechats:true, view:"archived"}`；
GET 的 body 由网关序列化成 query（`?include_peer_sidechats=true[&view=archived]`），`view` 只有 `active`/`archived`
（`?view=default` 被上游 400）。客户端因此按**两页**取：active → 150ms → archived，合并按 `session_id` 去重（先到者赢），
单页 100 条、总量 500 条封顶；任一页失败保留已取到的部分并返回 `truncated=true` + 原因，侧栏 `会话` 显示 `N+`。
缓存仍按账号、TTL 120s，缓存的是合并后的全量；`⌘R` /「同步会话」用 `force` 绕过缓存真打上游。

## 主区（`section.main`）

- 工具条 `.thead` 52px：标题 14.5/600 + `20 条`（mono 10 `--ink-3`）；右侧**胶囊容器** `.group`（`--panel-2`、padding 2、
  按钮 26×24、999 圆角、hover `--hover-lift`）+ 4 个 15px 图标（编辑/暂停/刷新/导出）。
- 消息区 `.stream`（`flex:1; min-height:0; overflow-y:auto; padding:22px 24px 6px`）→ `.col{max-width:672px; margin-top:auto}`；
  **底对齐靠 `margin-top:auto`，`.stream` 与 `.main` 都要 `min-height:0`**（否则 composer 被顶出窗口）。
- 日期 `.day`：两侧 1px 发丝线 + 9px mono、字距 .14em、大写（`昨天 · 12月23日`）。
- user：`.bub` 右对齐、`max-width:420px`、`--panel-2` 底 + 1px `--line`、**8px 圆角**、padding `10px 13px`、13/1.62；时间 mono 9 右对齐。
- assistant：`.who` = 4px 荧光方块（1px 圆角 + 6px 光晕）+ `MUSE`（9.5/700、字距 .13em）+ mono 9.5 时间；
  正文 `.txt` 13.5/1.68、`max-width:64ch`，段间 14px。
- 图片 `.imgcard` **300px 宽**、8px 圆角、1px `--line-2`、`--shadow-card`；caption 单行 mono 9 `文件名 · 659 KB · 1600×1600`；点击开 lightbox。
- Composer `.composer`（672 宽卡片，`--r-card`、1px `--line-2`、`--bg` 底、`--shadow-card`，实测 108 高 / `.cbox` 84）：
  textarea 46px（13px，占位 `问点什么…`）；底行 26px：回形针 14px、`⏎ 发送 · ⇧⏎ 换行`（9px mono）、右侧 26px 荧光发送键
  （7px 圆角、向上箭头 13px、`--send-grad` + `--btn-shadow`）。
  多行时 `LINE_H=46` 自增到 `MULTI_MAX=85`（最多三行）后内部滚，**空闲必须回到 46px**。
- `.jump` 与 `#hint` toast 浮在 composer 上方，不占布局。

## 组件（mock 里没有，用同一套 token 补，不引入新颜色）

sheet（`--r-shell` + `--shadow-win` + `--scrim` 遮罩）、toast、lightbox（`--scrim`）、空态、`dialog::backdrop`、
滚动条 8px（透明轨道、滑块 `--line-2`）、`:focus-visible` 焦点环 `--focus-ring`。

## 动效

hover/press 120ms `cubic-bezier(.2,.7,.3,1)`（只提亮背景或描边）；sheet 进出 180ms；不引入位移/缩放动画。

## 头像取数（三条路，按序短路）

1. `a:page` — 带该账号 cookie `GET https://muse.ai/`（另试 `/settings`、`/account`），在 HTML/RSC 里找
   `avatar(Url)?` / `profileImage` / `imageUrl` / `picture` / `photo` 附近的 `https://…`。
2. `b:api` — `/api/auth/check`、`/api/session/list`（POST）与 `/api/user/me`（GET）返回体里的头像字段；
   `Content-Type` 不是 JSON 直接记「返回的不是 JSON，无头像字段」。
3. `c:webview` — 复用该账号登录时那份 `WKWebsiteDataStore`（`store_uuid`）开 1×1 离屏 WKWebView 载 `https://muse.ai/`，
   eval 读 `img[src]`、`[data-avatar*]`、`performance` 里的图片请求、`localStorage` 里的头像键。

候选 URL 逐个校验 `200` + `Content-Type: image/*`（或 magic `\x89PNG` / `\xff\xd8` / `GIF8` / `WEBP`）且 ≥64B，
落盘 `~/Library/Application Support/com.rickylau.musemanager/avatars/<account_id>.<ext>`，写回 `accounts.avatar_path`（`user_version = 3`，迁移幂等）。
三条路全空 → `avatar_path` 保持 NULL：UI 什么都不画，设置 sheet 的「头像」小节逐条写出 a/b/c 各自结果。

## 禁止

假头像/首字母/字母方块占位、空进度条、编造百分比、会员卡、最近活动、侧栏系统权限块、
电竞风、大圆角（>12px 的卡/窗）、渐变玻璃拟态、emoji 图标、图标字体、装饰插画、纯黑 `#000`、双色强调
（荧光绿之外只用 `--up/--warn/--danger` 做状态）、`只说"拿不到"不给原因`（能力失败必须写 HTTP/字段级原因）。

## 键盘

⌘⇧A 登录新账号 · ⌘N 新建会话 · ⌘F 搜索 · ⌘R 同步会话 · ⌘, 设置 · ⌘1..9 切账号 · ↑↓ 切换账号 ·
`⏎` 发送 · `⇧⏎` 换行 · `⌘↩` 兼容发送 · Esc 关弹层/取消流式。
输入法组合中（`isComposing` / keyCode 229）不发送；流式中 `⏎` 不重发。

## 验收

与 `design/mac-v7-dark.html` / `mac-v7-light.html` × `docs/acceptance/v7-*.png` 并排比对。DOM 实测（`MUSE_UI_DUMP=1`）：

| 指标 | 1180×780 | 1024×680 |
|---|---|---|
| win / scroll / client | 1180×781 · 1180/1180 · 无横向溢出 | 1024×681 · 1024/1024 · 无横向溢出 |
| bar | 52 | 52 |
| cols（side/list/main） | 232 / 268 / 678 | 232 / 268 / 522 |
| side / stream | 232×727 / 670 | 232×627 / 514 |
| acct / row / meter | 84 / 34 / 189×3（fill 9） | 84 / 34 / 189×3（fill 9） |
| composer / cbox | 108 / 84 | 108 / 84 |
| foot / footInAside / navs | 231×113 / yes / 34,32,32 | 231×113 / yes / 34,32,32 |
| pct / pctFont | `5%` / 14px | `5%` / 14px |
| msgs / days / imgW / ava | 20 / 2 / 300 / none | 20 / 2 / 300 / none |

四项硬指标：① `document.body.scrollWidth === document.body.clientWidth`；
② `.foot` 三项完整可见且贴底（`footGap = 0`）；③ 账号卡 `.meter` 宽度 = 卡内容宽（`meterVsCard=eq`）且 fill = percentUsed；
④ 状态三行取真实值（会话/待审批/上次同步，截图里不得是 `—` 或旧值）。
两档 × 两主题 = 四张：`v7-1180-dark.png` / `v7-1180-light.png` / `v7-1024-dark.png` / `v7-1024-light.png`。
门禁：`cargo fmt --check` / `cargo clippy -D warnings` / `cargo test` / `tsc --noEmit` / `npm run build`。
