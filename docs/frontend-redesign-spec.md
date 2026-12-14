# ActForce 前端重新设计规格（v1 草案）

> 依据 2026-12-02 的产品决策重写。取代 `frontend-redesign-analysis.md` 中涉及工作区 / 执行手册 / 数据集的设想。  
> 范围：`actforce/web`（含 `packages/ui`、`chat-ui`、`file-manager`） + `actforce_super/web` 的壳层兼容。  
> 可视化样张：[`mockups/frontend-v1.html`](./mockups/frontend-v1.html)（浏览器直接打开；支持 `?view=files&theme=dark&lang=zh`）。

---

## 0. 决策记录（本版设计的硬约束）

| # | 决策 | 设计含义 |
|---|---|---|
| 1 | **不做工作区** | 删除 workspace 切换、workspace/personal 双作用域页面、按 workspace 存主题；全局只有"当前用户 + 授权状态" |
| 2 | **执行手册 / 数据集暂不做** | 不引入 tiptap 文档编辑器与 dataset 页面；但保留**可插拔能力注册表**，未来"类似但不同"的功能可挂进来 |
| 3 | **顶部导航** | 一级导航固定为 Chat / Files，未来项由注册表追加；不做左侧全局图标轨道 |
| 4 | **UI 更精致、更紧凑** | 圆角 2/4/6/8；间距 4px 网格；控件高 24/28/32/36；卡片、顶栏、侧栏、消息**无阴影**；层级靠 1px 边框与表面色差 |
| 5 | **一开始支持英文** | `en` + `zh-CN` 双语，key 全量抽取，CI 校验；默认按浏览器语言，回退 `en` |
| 6 | **支持暗色** | `light / dark / system` 三态；单一写入点；首屏防闪烁 |
| 7 | **聊天形态可扩展** | 统一 `Conversation` + `ChatKind` 注册表；首批 `ai`（直接对话）、`channel`（频道）、`thread`（频道内线程）；未来可加 room/run/broadcast 等 |
| 8 | **桌面端打开 webview** | 不要求把前端拆成可嵌入桌面壳的包；`chat-core` 不单独立包，作为 `web/src/features/chat` 内部模块；`actforce-web` 仍作为 super 的依赖包导出 |
| 9 | **保留社区版兼容面** | `index.js` 导出、`extensions` 形状、`index.css`、tailwind 可扫描、Chrome 84+（已确认） |
| 10 | **采用 A 珊瑚同色** | 整站单一强调色珊瑚 `#BE5237`：导航、选中、焦点、发送、关键行动统一使用；Logo 固定为 A0 品牌资产（珊瑚外圈 `#BE5237`、暖琥珀内瓣/中心 `#AE6E13`），亮/暗主题共用同一文件；主题只改界面表面，不改 Logo，`UI_LOGO_URL` 仍可覆盖 |

---

## 1. 设计原则

1. **Chat-first**：默认落在聊天；文件、报告是平级入口与聊天产物，不打断对话上下文。
2. **顶部一级导航 + 页面内二级结构**：一级切换"域"，域内自己管列表/详情；路由可深链、可刷新、可后退。
3. **安静的外观**：无渐变、无大阴影、无多余装饰；用字重、1px 边框、表面色差和留白表达层级。
4. **紧凑但可读**：默认控件 28px 高、正文 14px、辅助 12px；同一屏尽量多信息，但不牺牲点击目标（≥28px，移动端 ≥40px）。
5. **一个设计系统**：宿主、chat-ui、file-manager 共用 `packages/ui` 的 token 与原语，删除各自的 Button/Toast/Dialog/i18n。
6. **默认双语**：所有用户可见文案走 `t()`；不出现"半英文半中文"。
7. **服务端权威**：消息、会话、运行态以服务端为准；本地只留草稿与 UI 状态。
8. **可扩展**：导航、聊天类型、消息部件、产物渲染器都通过注册表扩展；super 只注入，不改壳。

---

## 2. 信息架构与路由

### 2.1 路由表

```text
/                                  → Navigate /chat
/login                             → 登录（独立极简壳）
/chat                              → 聊天首页（会话列表 + 空态）
/chat/ai/:conversationId           → 与 AI 的直接对话
/chat/ch/:channelId                → 频道
/chat/ch/:channelId/t/:threadId    → 频道内线程（右侧面板 / 窄屏整页）
/files                             → 文件根目录
/files/*path                       → 目录（面包屑同步）
/files/*path?preview=<path>        → 目录 + 右侧预览面板（URL 可分享）
/artifacts/:artifactId             → 产物阅读页（AuPage 等；v1 可先隐藏入口）
/settings/profile                  → 个人资料
/settings/preferences              → 外观（主题/语言/密度）+ 通知
/admin/users                       → 用户管理（管理员）
/admin/skills                      → 技能管理（管理员）
/admin/prompts                     → 快捷提示（管理员）
/admin/system                      → 系统设置（管理员）
/admin/status                      → 运行状态（管理员）
/admin/license                     → super 注入
/admin/*（未知）                    → 注册表生成
```

约定：

- **kind 写进 URL**：`ai` / `ch`，未来新增 kind 只加一段，不破坏旧链接。
- 详情页必须有"返回列表"路径；窄屏返回等同浏览器返回。
- 弹窗只用于确认、重命名、新建等短操作；设置/管理一律路由。
- 筛选、搜索、预览文件等可分享状态放 search params；会话/频道 ID 放 path。

### 2.2 一级导航（top nav）注册表

```ts
type NavItem = {
  id: string                 // 'chat' | 'files' | future
  path: string               // '/chat'
  labelKey: string           // 'nav.chat'
  icon: ComponentType        // lucide, 16px
  order: number
  visible?: (ctx: AppContext) => boolean   // 授权/功能开关
  badge?: (ctx: AppContext) => number | null
}

registerNavItem(item)  // 内置两项 + extensions.navItems + 未来 feature 自注册
```

- 右侧动作区固定：全局搜索（⌘K）、语言、主题、帮助、用户菜单。
- 不在导航栏放"新建"按钮；新建动作属于 Chat 页面自身。
- 移动端：导航保留在顶栏，只显示图标；左侧汉堡按钮打开会话抽屉（不引入底部 Tab，见样张）。

```text
┌───────────────────────────────────────────────────────────────────────────────┐
│ ◈ 元力场    Chat    Files                         ⌘K   EN ▾   ☾   ?   (A) ▾  │ 40px
└───────────────────────────────────────────────────────────────────────────────┘
```

- 顶栏 `bg-card` + 1px 下边框，**无阴影**。
- 当前 Tab：文字 `--fg` 600，底部 2px `--primary` 指示条；hover 仅 `--surface-2` 圆角 4。
- 语言菜单：English / 简体中文（显示当前语言，不显示国旗）。
- 主题菜单：Light / Dark / System（当前项打勾）。

---

## 3. 页面布局

### 3.1 聊天（桌面 ≥1200）

```text
┌──────────────────┬──────────────────────────────────────────────┬────────────────┐
│ + New            │  Design review · AI             [⌕] [⋯] [▣]  │  Artifact      │
│ [Search…]        ├──────────────────────────────────────────────┤  report.aupage │
│                  │                                              │                │
│ DIRECT           │  You · 10:24                                 │  [Preview]     │
│  ● Design review │  ┌──────────────────────────────┐            │                │
│  ○ Pricing copy  │  │ 把这份季度数据整理成报告        │            │  [Open full]   │
│                  │  └──────────────────────────────┘            │                │
│ CHANNELS         │                                              │                │
│  # general   3   │  AI · 10:24                                  │                │
│  # design        │  好的，我先读取数据。                          │                │
│  # random        │  ▸ 3 steps · 12s                             │                │
│                  │  已生成报告 …                                 │                │
│ THREADS          │                                              │                │
│  ↳ tokens?       │                                              │                │
│                  ├──────────────────────────────────────────────┤                │
│                  │ [＋] Ask anything…                  [Stop] [↑]│                │
└──────────────────┴──────────────────────────────────────────────┴────────────────┘
      280px                          自适应                         380–520px（可关）
```

- **会话侧栏 240–280px**（按断点）：`bg-surface-1`，右边框；分组标题 11px 大写、字距 0.06em、`--fg-muted`；行高 32、圆角 4、左内边距 8、图标 14、未读点 6。
- **主区**：页头 44px（标题 14/600、运行态点、动作 24 图标按钮），消息区最大宽 **720px** 居中，输入区同宽。
- **产物面板**：默认关闭；从消息里的附件/报告、或页头 `▣` 打开；可拖拽宽度（min 320 / max 560），记忆用户宽度；`<1200` 时变为覆盖式抽屉。
- **线程面板**：在频道中打开线程时，右栏换成 480px 线程；与产物面板互斥（同时只能开一个右栏）。
- **窄屏**：
  - `900–1200`：侧栏可折叠（默认折叠），无产物面板（抽屉）。
  - `<900`：单栏。会话列表 → 左侧抽屉（汉堡按钮）；聊天 → 全屏；线程/产物 → 全屏覆盖。

### 3.2 文件

```text
┌───────────────────────────────────────────────────────────────────────────────┐
│ Home / projects / Q4                    [Search] [⟳] [New folder] [Upload]   │ 44px
├──────────────┬────────────────────────────────────────────┬───────────────────┤
│ FOLDERS      │ Name            Size     Modified    Type  │ report.aupage     │
│ ▾ Home       │ 📁 assets       —        2d ago      Folder│ 84 KB · AuPage    │
│   ▾ Q4       │ 📄 report…      84 KB    1h ago      AuPage│                   │
│     assets   │ 📄 data.csv     1.2 MB   3h ago      CSV   │ [Preview]         │
│              │ 📄 notes.md     12 KB    Yesterday   MD    │ [Download] [⋯]    │
└──────────────┴────────────────────────────────────────────┴───────────────────┘
      220px                        自适应                        340–360px
```

- 左侧**树形目录导航 220px**（`FOLDERS`，懒加载子目录、可折叠、当前路径高亮），点击目录同步 URL；<900 隐藏。
- 文件页用单行工具栏（44）：左侧面包屑，右侧搜索/刷新/新建/上传，**不加卡片包裹**。
- 表格：表头 30、行 32、`border-bottom` 1px、hover `--surface-2`、选中 `--primary-soft`。
- 右侧预览 360px（`?preview=` 同步）；预览内容走统一 `PreviewRegistry`（图片/PDF/Office/CSV/音频/文本/AuPage）。
- 上传：按钮下拉（文件 / 文件夹）+ 拖拽整页高亮；进度在右下角统一"上传中心"里，不用每个文件一个弹窗。

### 3.3 设置 / 管理

```text
┌───────────────────────────────────────────────────────────────────────────────┐
│ Settings                                                        (user menu)   │
├──────────────────────┬────────────────────────────────────────────────────────┤
│ Profile              │  Display name   [                    ]                  │
│ Preferences          │  Email          [                    ]                  │
│ ───────────          │  Avatar         [Upload]                               │
│ Users (admin)        │                                                        │
│ Skills               │  [Cancel]  [Save]                                      │
│ Prompts              │                                                        │
│ System               │                                                        │
│ Status               │                                                        │
│ License (super)      │                                                        │
└──────────────────────┴────────────────────────────────────────────────────────┘
```

- 复用 `SettingsLayout`：左栏 200px、行 32、当前项 `--surface-2` + 2px 左边条；右栏内容最大宽 720。
- 表单：label 12px/500、控件 32、说明 12px muted、错误 12px destructive；分组之间 24，组内 12。
- 保存栏可 sticky 底部（12px 内边距 + 上边框），不用大按钮。

---

## 4. 视觉规格（可实现的数值）

### 4.1 圆角

```css
--radius-xs: 2px;   /* badge、kbd、tag、未读点容器 */
--radius-sm: 4px;   /* 按钮、输入、下拉项、会话行、Tab hover */
--radius-md: 6px;   /* 卡片、气泡、输入容器、popover、toast */
--radius-lg: 8px;   /* 对话框、抽屉、线程面板 */
--radius-full: 9999px; /* 头像、状态点 */
```

规则：**同一元素只用一档**；不出现 `rounded-xl/2xl/3xl`。禁止用圆角表达层级。

### 4.2 间距与尺寸

| Token | 值 | 用途 |
|---|---|---|
| `--sp-1` | 2 | 图标与文字微调 |
| `--sp-2` | 4 | 图标按钮内边距、标签间隙 |
| `--sp-3` | 8 | 行内 gap、按钮左右 padding（sm） |
| `--sp-4` | 12 | 控件组、列表左右 padding、卡片 padding（紧凑） |
| `--sp-5` | 16 | 页面左右 padding、卡片 padding（常规）、消息间距基准 |
| `--sp-6` | 20 | 区块间距、聊天消息上下留白 |
| `--sp-7` | 24 | 章节间距、设置分组 |
| `--sp-8` | 32 | 页面顶部大留白（仅空态/登录） |

控件高度：

| 尺寸 | 高度 | 字号 | 用途 |
|---|---|---|---|
| xs | 24 | 11 | badge、表格内操作、kbd |
| sm | 28 | 12–13 | 顶栏图标、工具栏、行内按钮、下拉项 |
| md | 32 | 13 | 默认按钮、输入框、页头动作 |
| lg | 36 | 14 | 登录/空态主按钮、移动端输入 |

- 4px 网格；**禁止 5/7/10/14 等非网格值**（图标尺寸除外：14/16/18/20/24）。
- 页面 padding：桌面 `16px 20px`；窄屏 `12px 16px`。
- 卡片内：`12px`；对话框内：`16px`；弹出菜单项：`6px 8px`。

### 4.3 阴影与边框

```css
--shadow-popover: 0 6px 20px hsl(220 20% 10% / 0.10);
--shadow-dialog:  0 16px 40px hsl(220 20% 10% / 0.16);
--shadow-focus:   inset 0 0 0 1px hsl(var(--ring) / 0.5);
```

- **无阴影**：顶栏、侧栏、页面、卡片、消息气泡、表格、输入框、Tab、Tooltip。
- **仅浮层有阴影**：popover/dropdown/select、dialog、drawer、toast。
- 分离优先用：`--surface-1/2` 表面差 + 1px `--border`；只有顶栏/侧栏/输入容器需要边框。
- 禁止渐变、玻璃拟态、彩色投影、发光。

### 4.4 颜色（Light / Dark）

> 值是 HSL 分量，沿用现有 `hsl(var(--x))` 写法。所有文本对比度 ≥ 4.5:1（小字）/ 3:1（大字与 UI 边界）。

| Token | Light | Dark | 说明 |
|---|---|---|---|
| `--bg` | `30 100% 99.2%` | `17.1 17.9% 7.6%` | 页面底（暖白） |
| `--surface-1` | `30 37.5% 96.9%` | `24 17.9% 11%` | 侧栏、表头、工具栏 |
| `--surface-2` | `25 33.3% 92.9%` | `23.1 18.3% 13.9%` | hover / 输入底 |
| `--card` | `0 0% 100%` | `22.5 16% 9.8%` | 卡片/容器 |
| `--fg` | `21.8 18% 12%` | `25.7 31.8% 91.4%` | 主文本 |
| `--fg-muted` | `21 9.9% 39.6%` | `21.8 12.9% 66.7%` | 次要文本 |
| `--fg-subtle` | `22 8% 52%` | `22 8% 58%` | 占位/禁用 |
| `--border` | `24.7 27% 87.6%` | `22.5 16.7% 18.8%` | 默认边框 |
| `--border-strong` | `24 20% 78%` | `22 15% 28%` | 输入/表头分隔 |
| `--primary` | `12 55.1% 48%` | `12 55.1% 48%` | 珊瑚主色（按钮底；白字 ≥4.5:1） |
| `--primary-foreground` | `0 0% 100%` | `0 0% 100%` | primary 实底上的文字 |
| `--primary-text` | `11.3 57% 42%` | `16.3 65.6% 64.7%` | 链接、图标、soft 底上的文字 |
| `--primary-soft` | `15.7 74.2% 93.9%` | `13.1 38.1% 16.5%` | 选中底/标签底 |
| `--action` | 同 primary | 同 primary | 别名；A 方案不再区分「场/力」双色 |
| `--action-foreground` | `0 0% 100%` | `0 0% 100%` | 主行动文字 |
| `--action-text` | 同 primary-text | 同 primary-text | 主行动链接/图标 |
| `--action-soft` | 同 primary-soft | 同 primary-soft | 主行动浅底 |
| `--destructive` | `3.2 71.3% 41%` | `4.9 83% 65.5%` | 危险（刻意比珊瑚更红） |
| `--success` | `152 55% 34%` | `152 50% 48%` | 成功 |
| `--warning` | `35 85% 34%` | `35 85% 58%` | 警告（金色，和珊瑚拉开） |
| `--info` | `200 75% 34%` | `200 75% 62%` | 信息（蓝，避免和品牌暖色混淆） |
| `--ring` | `12 55.1% 48%` | `16.3 65.6% 64.7%` | 焦点环 |

- 语义色只用于状态与提示，不用于大面积装饰。
- 图表色：`--chart-1..5` 由珊瑚、金、绿、青、暖灰组成；亮暗各一套，ECharts 通过读取 CSS 变量切换。
- 链接色 = `--primary-text`，hover 加下划线；不使用蓝色默认链接。
- A 方案是单强调色：`--primary` / `--action` 都指向珊瑚 `#BE5237`，导航、选中、发送、提交、确认统一使用。
- soft 底上的文字/图标用 `--primary-text`；危险色刻意偏红，避免和品牌珊瑚混淆。

### 4.5 字体与排版

```css
--font-sans: ui-sans-serif, -apple-system, "Segoe UI", Roboto, "Helvetica Neue",
             Arial, "Noto Sans", "PingFang SC", "Noto Sans CJK SC",
             "Microsoft YaHei", sans-serif;
--font-mono: ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace;
```

- **不自托管 Outfit/Merriweather/Fira Code**（当前 CSS 声明了但未加载）；避免额外字体请求与 Chrome 68 兼容风险。
- **中文回退顺序**：`PingFang SC` → `Noto Sans CJK SC` → `Microsoft YaHei`。不要让 Linux 上只有 Light 字重的 Microsoft YaHei 抢到中文回退。
- 不强制 `-webkit-font-smoothing: antialiased` / `text-rendering: optimizeLegibility`；使用浏览器默认抗锯齿，避免小字号中文变细、发虚。
- 字号：11（标签/表格头）、12（meta/说明）、13（UI 默认）、14（正文/聊天）、16（页面标题）、20（空态标题）、24（登录品牌）。
- 行高：UI 1.35；正文 1.6；聊天 1.65。
- 字重：400 正文、500 控件、600 标题；不用 700+（除登录品牌）。
- 表格数字 `font-variant-numeric: tabular-nums`。
- 英文界面句子用 sentence case；按钮不加句号；输入占位用 `…`。

### 4.6 动效

- 120ms `ease-out`；仅用于 hover/选中/浮层出现；不做位移超过 4px 的动画。
- 流式文本用平滑渲染（chat-ui 已有），不做打字机光标闪烁。
- 尊重 `prefers-reduced-motion`：关闭非必要过渡。

---

## 5. 组件规格

### 5.1 原语清单（`packages/ui`）

| 组件 | 关键规格 |
|---|---|
| `Button` | 变体 primary / secondary / ghost / danger / link；尺寸 xs24 / sm28 / md32 / lg36；radius 4；无阴影；图标 14/16；loading 时保留宽度 |
| `IconButton` | 28×28（sm）/ 32×32（md）；ghost；必须有 `aria-label` |
| `Input` / `Textarea` | h32；radius 4；border；focus 只改边框为 `--primary`，不加外环；错误态 destructive 边框；前缀/后缀图标 14 |
| `Select` | 触发同 Input；菜单 radius 6 + popover 阴影；项 h28 |
| `Checkbox` / `Radio` / `Switch` | 16/18；只用 primary；label 13 |
| `Tabs`（页内） | segmented：容器 `--surface-2` radius 4 padding 2；项 h24 radius 4；激活 `--card` + 1px border（无阴影） |
| `Tooltip` | 深色底（`--fg`）+ 反色字；12px；radius 4；延迟 300ms；无箭头或小箭头 |
| `Popover` / `DropdownMenu` | radius 6；1px border；popover 阴影；padding 4；项 h28 radius 4；快捷键右对齐 11px |
| `Dialog` | 宽 480/640；radius 8；header 48（标题 14/600）；body 16；footer 12 上边框；仅浮层阴影 |
| `AlertDialog` | 同 Dialog，宽度 400；危险操作主按钮 danger |
| `Drawer` | 右侧；宽 360/480；窄屏全屏；radius 0（贴边） |
| `Toast` | 右下；宽 320；radius 6；1px border；浅阴影；4s；可堆叠 3 条；带关闭 |
| `Avatar` | 24/28/32；圆形；fallback 首字母；在线点 6px |
| `Badge` | h18；radius 3；11px；soft 底色（primary-soft / destructive/10） |
| `Skeleton` | `--surface-2` 呼吸；不做彩虹 shimmer |
| `Spinner` | 14/16/20；currentColor |
| `EmptyState` | 图标 20、标题 14/600、说明 12、动作 sm；居中，上下 32 |
| `Table` | 头 30/11 大写；行 32/13；边框分隔；排序图标 12；空态用 EmptyState |
| `Pagination` | 高 28；当前页 primary-soft |
| `CommandPalette` | ⌘K；宽 560；输入 36；分组结果 28 行；键盘全操作 |
| `ScrollArea` | 6px 滚动条；hover 加深；不占布局 |
| `Kbd` | h18；radius 3；border；11px mono |

### 5.2 业务组件

| 组件 | 规格 |
|---|---|
| `PageHeader` | 44px；标题 14/600 + 可选 meta；右侧动作 28；sticky；滚动时加下边框（无阴影） |
| `Toolbar` | 32px；左侧面包屑/筛选，右侧动作；`--surface-1` 可选 |
| `ListRow` | 32px；左图标 14、主文 13、右侧 meta 11/12；hover `--surface-2`；选中 `--primary-soft`（暗色下仍保持可读） |
| `SectionLabel` | 11/600 大写，字距 .06em，`--fg-muted`，上间距 12 |
| `MessageItem` | 用户：右对齐、气泡 `--surface-2` + 1px border、radius 6、max 560、padding 8/10；AI：左对齐无气泡、正文 14/1.65、头像/AI 标 24；hover 显示动作（24 图标，ghost） |
| `MessageGroup`（频道） | 连续同人 5 分钟内合并；首条显示头像/名字/时间；后续缩进对齐 |
| `StepList` | 可折叠；行 24；图标 14；文字 12；默认折叠为"3 steps · 12s" |
| `Composer` | 容器 radius 6 + border；focus 只改边框为 `--primary`，不加外环；内部 textarea 14/1.5、padding 8/10；底部工具栏 28；发送 28 action；附件 chip 24（radius 4）；`⌘/Ctrl+Enter` 发送 |
| `AttachmentChip` | h24；图标 14；名字 12 单行省略；关闭 14；上传中显示 1px 进度条 |
| `ArtifactCard` | 消息内：图标 20 + 标题 13 + 类型/大小 11 + "Open" 28；无卡片阴影 |
| `ChannelHeader` | 高 44：`#` 名称 14/600、topic 12 muted、成员头像组、搜索/置顶/更多 |
| `ThreadPane` | 480；头 44（"Thread" + 关闭）；根消息置顶（`--surface-1`）；回复列表；底部 Composer |
| `ConfirmService` | `confirm({ titleKey, descKey, tone })` → Promise；统一 AlertDialog；禁止 `window.confirm/alert` |
| `ToastService` | `toast.success/error/info`；统一从 `packages/ui` 导出 |

---

## 6. 聊天域设计

### 6.1 领域模型

```ts
type ConversationKind = 'ai' | 'channel' | 'thread' /* 可注册扩展 */

interface Conversation {
  id: string
  kind: ConversationKind
  title: string
  subtitle?: string          // channel topic / AI 模型名
  avatar?: string
  unreadCount: number
  pinned?: boolean
  muted?: boolean
  updatedAt: string
  parentId?: string          // thread → channel
  rootMessageId?: string     // thread 根消息
  participants?: Participant[]
}

interface Participant {
  id: string
  name: string
  avatar?: string
  kind: 'human' | 'agent'
  presence?: 'online' | 'away' | 'offline'
}

type MessagePart =
  | { type: 'text'; text: string }
  | { type: 'image'; url: string; alt?: string }
  | { type: 'file'; name: string; url: string; mime: string; size?: number }
  | { type: 'artifact'; artifactId: string; artifactKind: 'aupage' | 'chart' | 'table' }
  | { type: 'steps'; steps: StepStatus[] }
  | { type: 'system'; event: 'join' | 'leave' | 'rename' | string; data?: unknown }

interface Message {
  id: string
  conversationId: string
  kind: 'user' | 'assistant' | 'member' | 'system'
  sender?: Participant
  parts: MessagePart[]
  status: 'pending' | 'streaming' | 'done' | 'error'
  createdAt: string
  replyTo?: string
  meta?: { elapsed?: number; queuePosition?: number; editedAt?: string }
}
```

### 6.2 ChatKind 注册表

```ts
interface ChatKindDescriptor {
  id: string
  segment: string                 // URL: /chat/<segment>/:id
  labelKey: string                // 侧栏分组名
  icon: ComponentType
  order: number
  listGroup: 'direct' | 'channels' | 'threads' | string
  capabilities: {
    attachments?: boolean
    steps?: boolean
    queue?: boolean
    artifacts?: boolean
    mentions?: boolean
    presence?: boolean
    threading?: boolean
    typing?: boolean
  }
  transport: TransportId          // 'ai-ws' | 'channel-ws'
  Header?: ComponentType<{ conversation: Conversation }>
  Composer?: ComponentType<ComposerProps>
  create?: () => Promise<Conversation>
}
```

v1 内置：

| kind | segment | 分组 | 能力 | 传输 | 说明 |
|---|---|---|---|---|---|
| `ai` | `ai` | Direct | 附件/步骤/排队/产物 | `ai-ws` | 现有 actforce WS 全套能力 |
| `channel` | `ch` | Channels | 提及/在线/线程/输入中 | `channel-ws` | 已就绪：`/api/channels/*`；侧边栏与 `ai` 共用 `/chat` 入口，频道在 `/chat/ch/:id` |
| `thread` | `t`（嵌套在 channel 下） | Threads | 同 channel + 根消息 | `channel-ws` | 已就绪：`/api/threads/{tid}`、`subscribe.thread_ids` |

未来扩展（示例，不实现）：`room`（多人 + 多 Agent）、`run`（任务执行会话）、`broadcast`（只读公告）。新增只需注册 descriptor + transport，不改列表/消息/壳。

### 6.3 传输与状态

```text
features/chat/
  transport/types.ts        ChatEvent 定义（跨传输统一）
  transport/aiWs.ts         现有 /api/chat/ws：snapshot/token/step_status/queued/done/...
  transport/channelWs.ts    /api/channels/ws：thread.*/message.* → store；WS 只是提示
  sync/channelSync.ts       /api/channels/sync?since=：增量游标（真值来源），
                            `sync.required` / `410 sync_expired` 时重新引导
  store/conversations.ts    列表、分组、未读、置顶
  store/messages.ts         按会话归一化消息
  store/runtime.ts          流式、步骤、排队、连接、输入中
  store/drafts.ts           仅草稿（按会话，10KB 上限）
  reducer.ts                纯函数：ChatEvent → state（单测覆盖）
  selectors.ts
```

统一事件：

```ts
type ChatEvent =
  | { type: 'snapshot'; conversationId: string; messages: Message[]; runtime?: RuntimeState }
  | { type: 'message.created'; message: Message }
  | { type: 'message.delta'; conversationId: string; messageId: string; text: string }
  | { type: 'message.updated'; message: Message }
  | { type: 'steps.updated'; conversationId: string; steps: StepStatus[] }
  | { type: 'queue.updated'; conversationId: string; position: number }
  | { type: 'presence.updated'; conversationId: string; participants: Participant[] }
  | { type: 'typing'; conversationId: string; participantId: string; until: number }
  | { type: 'error'; conversationId: string; message: string }
```

规则：

- 消息/会话**不写 localStorage**；草稿与"上次打开的会话"才写。
- 乐观发送：先插 `pending` 消息，收到服务端 id 后替换；失败保留并显示重试。
- 每个会话一个运行态；允许后台并行；侧栏用 6px 点表示运行中。
- 切换会话不中断流；`snapshot` 用于重连/刷新恢复。
- 渲染与传输解耦：`MessageItem` 只认 `Message`，不认 kind；kind 只影响 Header/Composer/分组。

### 6.4 线程交互

- 频道消息悬浮动作含"Reply in thread"；点击 → URL 变 `/chat/ch/:id/t/:threadId`，右栏 480 打开。
- 线程头显示根消息摘要（点击跳回频道定位）；回复列表用频道消息样式但缩进 0；底部 Composer 支持附件/提及。
- 关闭线程 → 回到 `/chat/ch/:id`，保留滚动位置。
- 窄屏：线程整页覆盖，顶部返回。
- AI 会话默认不开线程；`threading` 能力留待"分支对话"需求。

### 6.5 消息渲染

- 文本：Markdown（GFM）+ 代码高亮（按需异步加载语言）；表格/引用/任务列表沿用现有 chat-ui。
- 流式：复用 chat-ui `SmoothText` 或 rAF 合批；完成后以服务端消息替换。
- 步骤：默认折叠；展开为 12px 行；状态用 6px 圆点（运行中脉冲、成功 success、失败 destructive），不用彩色背景块。
- 排队/推理未就绪：输入框上方 28px 提示条（`--warning` 左边框 2px + `--surface-1` 底），无阴影。
- 附件：图片缩略图 96×96（radius 4）；其它用 `AttachmentChip`；点击 → 产物面板或 `/files`。
- 错误：消息内 1px destructive 边框 + 重试按钮；网络断开用顶栏下方全局条，不用 toast 刷屏。

---

## 7. 国际化（en / zh-CN）

### 7.1 方案

- `i18next` + `react-i18next`，**静态打包语言资源**（不用 HTTP backend，避免首屏闪烁与额外请求）。
- 语言文件：`web/src/locales/en.json`、`zh-CN.json`，按域分组：

```json
{
  "common": { "save": "Save", "cancel": "Cancel", "delete": "Delete", "retry": "Retry" },
  "nav": { "chat": "Chat", "files": "Files" },
  "chat": {
    "new": "New chat",
    "composer": { "placeholder": "Ask anything…" },
    "status": { "queued": "Queued · {{position}} ahead" },
    "thread": { "title": "Thread", "reply": "Reply" }
  },
  "files": { "empty": "No files yet", "upload": "Upload" },
  "errors": { "network": "Network error. Try again." }
}
```

- 默认语言：`localStorage.actforce.lang` → 浏览器 `zh*` 用 `zh-CN`，其余 `en`；`fallbackLng: 'en'`。
- 切换即时生效，更新 `<html lang>`，不刷新页面。
- 日期/数字用 `Intl.DateTimeFormat` / `Intl.NumberFormat`；相对时间自写小函数（避免 Chrome 68 不支持 `Intl.RelativeTimeFormat`）。
- 后端返回的业务文案（技能名、错误 detail）原样显示，不翻译。

### 7.2 约束

- **禁止硬编码用户可见文案**；`t('key')` 的 key 必须存在。
- CI 脚本 `scripts/check-i18n.mjs`：
  1. 扫描 `t('...')` 与 `<Trans i18nKey>`；
  2. 与 `en.json` 比对缺失/多余 key；
  3. 检查 `en.json` / `zh-CN.json` 结构一致；
  4. 扫描 `src` 中中文字面量（白名单：locale 文件、注释、示例数据）。
- 文案风格：英文 sentence case；中文与英文/数字之间加半角空格；按钮 1–2 词。
- 语言菜单显示 "English" / "简体中文"，不显示国旗。
- 可选：登录用户把语言存到用户设置；未登录用 localStorage。

---

## 8. 暗色模式

- 三态：`light | dark | system`，存 `localStorage.actforce.theme`；`system` 跟随 `matchMedia('(prefers-color-scheme: dark)')`。
- 单一写入点：`useTheme()` 只写 `<html class="dark" data-theme-mode="...">`；其它组件只读。**禁止**页面/布局再写 `data-theme`。
- 首屏防闪烁：`index.html` 内联 10 行脚本，在 CSS 前设置 class。
- `color-scheme: light dark` + `<meta name="color-scheme">`，让原生滚动条/表单跟随。
- 图表/预览：ECharts 从 CSS 变量读色，主题切换时 `setOption` 重绘；Office/PDF 预览容器使用 `--surface-1` 背景。
- 主题切换不重建路由、不丢聊天状态。
- 默认跟随系统；首次访问不强制。

---

## 9. 响应式与布局系统

| 断点 | 布局 |
|---|---|
| `<640` | 单栏；顶栏 40（图标导航 + 汉堡）；会话抽屉；线程/预览整页 |
| `640–899` | 单栏 + 会话抽屉；设置左栏折叠成顶部 Select |
| `900–1199` | 聊天：侧栏 240 + 主区；无产物面板（抽屉）；文件：表格 + 预览抽屉 |
| `1200–1439` | 聊天：侧栏 260 + 主区 + 产物面板 340（可关）；文件：表格 + 预览 340 |
| `≥1440` | 聊天：侧栏 280 + 主区 + 产物面板 380；主区内容仍限宽 720，两侧留白，不放大字号 |

- 用 CSS Grid 做壳层（`grid-template-columns: auto minmax(0,1fr) auto`），避免 `min-w-0` 救火。
- 基线 **Chrome 84+**：flex `gap` 可用；`:focus-visible` 从 86 才支持，已用 `@supports not selector(:focus-visible)` 回退到 `:focus`。
- 移动端点击目标 ≥40×40；桌面 28 即可。

---

## 10. 代码结构

```text
web/
├─ src/
│  ├─ app/
│  │  ├─ main.tsx / App.tsx
│  │  ├─ router.tsx                 // 路由表（含 lazy）
│  │  ├─ providers.tsx              // Auth/Config/Entitlements/Theme/I18n/Toast
│  │  └─ guards.tsx                 // 登录/授权/错误边界
│  ├─ shell/
│  │  ├─ AppLayout.tsx
│  │  ├─ TopBar.tsx
│  │  ├─ NavTabs.tsx
│  │  ├─ UserMenu.tsx / LangMenu.tsx / ThemeMenu.tsx
│  │  ├─ CommandPalette.tsx
│  │  └─ PageHeader.tsx / Toolbar.tsx
│  ├─ features/
│  │  ├─ chat/                      // §6 全部
│  │  ├─ files/
│  │  ├─ artifacts/                 // AuPage + PreviewRegistry
│  │  ├─ settings/                  // profile/preferences/admin
│  │  └─ auth/
│  ├─ components/ui/                // 若暂不拆包，先放这里；最终与 packages/ui 同步
│  ├─ lib/
│  │  ├─ http.ts                    // 唯一 fetch 出口、错误规范化、鉴权、超时
│  │  ├─ endpoints.ts               // 所有 API 路径集中
│  │  ├─ i18n.ts / theme.ts / format.ts / keyboard.ts
│  ├─ locales/{en,zh-CN}.json
│  └─ styles/{tokens.css,global.css}
├─ packages/
│  ├─ ui/                           // token + 原语 + toast/confirm 服务（可被 file-manager 复用）
│  ├─ chat-ui/                      // 只保留消息原语 + Markdown，改用 ui token
│  └─ file-manager/                 // 删除自带 ui/toast/dialog/i18n，改用 packages/ui
```

- `lib/http.ts` 是唯一 `fetch` 出口；组件里不再出现 `fetch`。
- 所有 API 路径集中在 `endpoints.ts`，与 Rust handler 一一对应，便于后端变更时全局搜索。
- 不引入重型 query 库（TanStack Query 等）以避免 Chrome 68 兼容与包体风险；列表用轻量 `useAsync` + store 失效标记，聊天用事件驱动 store。
- 新代码用 TS；旧 `Thread.jsx` 等迁移时逐步替换，不要求一次性 TS 化。

### 10.1 扩展点（super / 未来功能）

```ts
type Extensions = {
  // 兼容旧字段
  entitlementsFailOpen?: boolean
  adminTabs?: AdminTab[]            // 旧：映射到 /admin/<id>
  banners?: ReactNode
  accessFallback?: ReactNode
  headerActions?: ReactNode

  // 新增
  navItems?: NavItem[]
  adminSections?: AdminSection[]    // 路由化
  routes?: RouteObject[]            // 追加到 / 下
  chatKinds?: ChatKindDescriptor[]  // 未来聊天类型
  artifactRenderers?: ArtifactRenderer[]
}
```

- `adminTabs` 与 `adminSections` 同时支持：前者转成设置左栏项，保证 super 不用改。
- 语言包可被扩展注入（`extensions.messages`），用于私有产品文案。
- 新功能"类似但不同"（如未来的报告/运行/知识）通过 `navItems + routes + chatKinds + artifactRenderers` 挂载，不改 AppShell。

---

## 11. 页面状态清单（必须设计）

| 页面 | 状态 |
|---|---|
| Chat | 空态（欢迎 + 快捷提示）、加载历史、流式中、排队、推理未就绪、错误/重试、断线重连、无权限（授权阻断）、无会话（删除后） |
| Channel | 无消息、无成员、加入中、被移除、频道不存在、未读分隔线、@我、线程打开/关闭 |
| Files | 空目录、加载、无搜索结果、上传中/失败/重试、预览不支持、权限不足、路径不存在 |
| Settings | 加载、保存中、保存成功（inline 提示，不用 toast 刷屏）、校验错误、无权限 |
| 全局 | 首屏 loading（品牌 + spinner，不闪白）、配置失败、网络离线条、会话过期、404 |

---

## 12. 兼容性与开放决策

### 必须保留

1. `actforce-web` 包导出（`App/AccessGate/ConfirmDialog/Toast/Auth/Entitlements/getAuthHeaders/handleApiResponse/md5`）。
2. `extensions` 旧字段（见 §10.1）。
3. `actforce-web/index.css` 可 import；tailwind 配置可扫描 `actforce-web`、`chat-ui`、`file-manager`。
4. 后端 API 路径不变；新增 UI 状态从现有字段派生。
5. super 构建通过（每次 PR 跑一次 super `pnpm build`）。

### 待确认（影响实现）

| # | 问题 | 建议 |
|---|---|---|
| 1 | ~~Chrome 68 是否硬要求？~~ **已确认：Chrome 84+** | 已移除 legacy 产物；flex gap 可用；`:focus-visible`（86+）提供 `@supports` 回退 |
| 2 | ~~频道后端何时可用？~~ **已确认：已挂载** | `teamchat` 已合并为 `actforce-core` 的 `channels` 模块，`/api/channels/*` 与 `/api/channels/ws` 可用；前端 channel/thread 按 P4 实施，切换前仍可 mock |
| 3 | **频道模型**：是否 human+agent 混合、线程是否只有一层、是否要 @/已读/表情 | 建议 v1：单层线程、@、在线状态、未读；表情/引用/附件第二阶段 |
| 4 | **默认语言**：中文用户默认 zh、其他 en？还是全默认 en | 建议浏览器检测（zh→zh-CN，其它→en），登录后以用户设置为准 |
| 5 | ~~品牌色是否继续用橙？~~ **已确认：采用 A 珊瑚同色** | 主色/行动色统一 `12 55.1% 48%`（`#BE5237`）；`--action` 保留为语义别名，不再使用 D 的靛蓝 + 琥珀双色 |
| 6 | **产物/报告是否现在占一级导航？** | v1 不占；先作为聊天产物 + `/artifacts/:id` 隐藏路由；报告列表就绪后再加 NavItem |

---

## 13. 迁移计划（按新范围调整）

| 阶段 | 内容 | 验收 |
|---|---|---|
| **P0 设计基座**（1–2 周） | `tokens.css` + `packages/ui` 原语 + en/zh 语言包骨架 + i18n 校验脚本 + 主题三态 + lint/stylelint（禁止非 token 圆角/阴影/调色板色） | 组件页（Storybook 或 `/dev/ui`）可切语言/主题；`check-i18n` 通过；无 `rounded-xl`、无卡片阴影 |
| **P1 壳与路由**（1–2 周） | `AppLayout/TopBar/NavTabs`；路由（chat/files/settings/admin）；登录页；`PageHeader/Toolbar`；旧聊天先挂在 `/chat/ai/:id` | 深链/刷新/后退可用；super 构建通过；功能无回归；窄屏 Tab 可用 |
| **P2 聊天模型**（2–3 周） | `Conversation/Message/Part` + `ChatKind` 注册表；会话侧栏（Direct/Channels/Threads）；Composer/消息/步骤/附件重构；右侧产物面板；草稿；断线恢复 | AI 全能力等价；`Thread.jsx` 拆到 <400 行；reducer 单测；消息不落 localStorage |
| **P3 文件与设置**（1–2 周） | 文件页面路由化 + 预览面板 + 统一 `PreviewRegistry`；上传中心；设置/管理路由化；Confirm/Toast 服务替换 `window.*` | `/files/*` 可分享；预览与聊天共用；`window.confirm/alert` 清零；暗色下 Office/PDF 可读 |
| **P4 频道/线程**（2–3 周，后端已就绪） | `channelSync` + `channelWs` 两段式；按 `capabilities.presentation` 渲染（时间线 / 帖子列表 / 画廊）；频道列表/头部/线程面板；未读与通知 | 游标恢复（`since` → `sync.required` → 重新引导）；多会话并行；线程 URL 可分享；移动端整页 |
| **P5 打磨**（1–2 周） | 键盘/⌘K、a11y、空态/错误态、性能（虚拟列表、懒加载、bundle 预算）、字体/图标统一、super 回归 | 首屏 gzip ≤220KB；聊天路由 ≤400KB；axe 无严重问题；中英 + 明暗 4 组合截图验收 |

> P1 之前不重写聊天；P2 之前不接频道；避免"重构 + 新功能"叠加。

---

## 14. 验收清单（设计/实现共用）

- [ ] 顶栏一级导航：Chat / Files；键盘可达；窄屏图标导航 + 会话抽屉。
- [ ] 所有页面均有 URL；刷新/后退/分享不丢状态。
- [ ] 圆角只用 2/4/6/8/full；无 `rounded-xl+`。
- [ ] 卡片/顶栏/侧栏/消息/表格**无阴影**；仅浮层有阴影。
- [ ] 页面 padding 16/20；控件 24/28/32/36；无 5/7/10 间距。
- [ ] 中文/英文切换即时生效，无硬编码文案；`check-i18n` 通过。
- [ ] Light / Dark / System 三态；首屏不闪白；图表/预览跟随。
- [ ] 聊天：AI 全能力等价；步骤/排队/附件/产物面板；断线重连；消息不落 localStorage。
- [ ] 频道/线程：URL 可分享；右栏互斥；窄屏整页；未读与 @。
- [ ] 文件：面包屑、搜索、上传中心、预览面板、空态/错误态。
- [ ] 设置/管理：路由 + 左栏；保存反馈 inline；无 `window.confirm/alert`。
- [ ] 对比度：正文 ≥4.5:1；UI 边界 ≥3:1；焦点环可见。
- [ ] 性能预算：首屏 gzip ≤220KB；AuPage/ECharts/Office 全异步。
- [ ] 兼容：super 构建通过；Chrome baseline 按 §12 决策验证。
- [ ] 截图：1440/1280/834/390 × en/zh × light/dark，共 16 张归档。

---

## 附录 A：与旧分析文档的差异

| 旧设想 | 本版 |
|---|---|
| 工作区、个人/工作区双作用域 | 删除 |
| 执行手册（BlockEditor）、数据集 | 不做；保留扩展注册表 |
| 左侧全局图标轨道 | 改为顶部一级导航 |
| 4 套主题 × 亮暗 | 1 套品牌色 × 亮/暗/系统 |
| 圆角 6–8、卡片 | 圆角 2–8、卡片无阴影、间距收紧 |
| i18n 后置 | 一开始 en + zh-CN |
| `@actforce/chat-core` 独立包供桌面复用 | 不拆包；桌面 = webview |
| 聊天仅 AI | AI + channel + thread，kind 可注册 |
| 产物面板后置 | 作为聊天一等交互（AuPage/预览） |

## 附录 B：首批要写的测试

- `reducer`：token 合批、步骤更新、排队→处理、done 回填、snapshot 恢复、错误。
- `i18n`：key 完整性、语言切换、复数。
- `theme`：三态、系统跟随、无闪烁（e2e 断言 `html.class`）。
- `routes`：深链、刷新、404、权限守卫。
- `files`：路径编码/解码、`?preview=` 同步、上传失败重试。
- 冒烟：登录 → 发消息 → 停止 → 附件预览 → 产物面板 → 文件 → 设置保存 → 切语言/主题。

---

## 附录 C：实现状态（2026-12-02，未提交）

已完成（本次代码改动）：

- 顶部导航（Chat / Files + `navItems` 注册表）、URL 路由、`/login` 独立页。
- 设计 token（圆角/间距/无阴影/语义色）与暗色三态；Chrome 84+ 构建（移除 legacy 产物）。
- 设置/管理路由化（Profile / Preferences / Users / Skills / Prompts / System / Status / 扩展）。
- 聊天外壳：会话侧栏、页头、空态、Composer、消息/步骤/附件样式；右侧产物面板（AuPage 紧凑模式）。
- 文件页：左侧树形目录 + 表格 + 右侧预览面板；URL 同步路径与 `?preview=`；上传/新建/重命名/删除/搜索。
- 双语（en / zh-CN）静态语言包 + `t()` 校验；管理员面板通过 `legacy.js` 过渡字典完成英文化。
- 统一 `ui/input`、`ui/modal`、`ConfirmDialog`、`Toast`；删除旧 `AdminDialog/FileManagerPage/FileBrowserDialog/FilePreviewList/LoginDialog/ProfileSettingsDialog/UserMenu/AgentSelector/RichTextEditor`。
- 路由级 `ErrorBoundary`（单页崩溃不再白屏）。
- `@actforce/file-manager` 的预览组件修正鉴权（`actforce-token`）。
- Logo 采用 A0 配色并固定为品牌资产：`web/public/actforce-logo-a0.svg` 在亮/暗主题共用，不随主题改色；整站 UI 使用 A 珊瑚单强调色。若未来内容区支持独立主题，Logo 仍属应用壳层，不参与内容主题。`UI_LOGO_URL` 可覆盖。

待办：

- 频道/线程（等待后端 API；当前仅保留 `ChatKind` 设计）。
- `/artifacts/:id` 报告列表与全屏阅读页。
- 旧 admin 组件的视觉密度进一步对齐（当前结构已英文化，样式仍是旧布局）。
- i18n CI 脚本、Playwright 冒烟、bundle 体积门禁。
