# Design

## Context

当前相关事实：

- `conversations` 表（`crates/actforce-core/src/database.rs`）只有 `title / owner_identity_id /
  agent_backend / llm_model_id / created_at / updated_at`，没有项目归属；`ConversationCreate` /
  `ConversationUpdate` / `ConversationResponse` 位于 `models.rs`。
- QuickPI 运行时（`crates/quickpi/src/paths.rs`、`runtime.rs`）把每个 conversation 的 workspace
  固定为 `<agent_dir>/workspace/<conversation_id>`，并作为工具 cwd / allowed root；session 状态在
  `<agent_dir>/sessions/`，与 workspace 分离。
- 聊天附件固定存于 `ACTFORCE_DATA_ROOT/files/chat/<conversation_id>`；删除会话只清理该附件目录。
- AI 会话列表由 `web/src/lib/aiThreads.js` 与 `web/src/components/chat/ChatSidebar.jsx` 渲染，
  模型选择由 `Thread`/`threadStore` 承担；设置已有通用 overlay `SettingsLayout` 与 `/settings/*` 路由。
- Pi Star 的目录选择器参考实现：
  - `ui/src/components/DirectoryPicker.tsx`：portaled 模态框、路径表单、上级/主目录、隐藏目录、
    排序、过滤、新建目录、竞态保护、点击遮罩判定、无障碍与移动端高度；
  - `ui/src/lib/directory-picker.ts`：`sortDirectoryEntries`、`directoryFilterText`、
    `filterDirectoryEntries`、`formatDirectoryModified`；
  - `crates/pi-star/src/routes/misc.rs`：`GET/POST /api/cwd/browse` 的路径规范化、隐藏目录判定
    （dot + Windows hidden attribute）、仅列目录、`modifiedMs`、重复创建 409；
  - `ui/src/lib/sidebar-prefs.ts`：隐藏目录/排序偏好写 `localStorage`。

## Goals / Non-Goals

**Goals:**

- 项目是用户私有本地配置；默认项目位于用户根目录；会话有效目录可预测且与会话存储解耦。
- 项目 CRUD/归属/默认项目/删除回落完整，且有清晰 4xx 错误码。
- 目录选择全端统一，行为对标 Pi Star，并接入 ActForce 认证、i18n 与视觉 token。
- 历史 `project_id = NULL` 会话无需迁移即可正常工作；新会话默认落到默认项目。

**Non-Goals:**

- 不做项目共享/团队成员/可见范围；不把项目暴露给频道或连接器。
- 不引入系统目录选择器（Tauri dialog/rfd 等）或平台分支 picker。
- 不做项目目录的文件浏览/编辑新 UI（沿用已有文件/附件能力）。
- 不检查运行中会话；不强制中断/重建运行中的 QuickPI 运行。
- 不把内部 workspace/附件目录迁到项目目录，也不把项目目录纳入数据目录清理逻辑。

## Decisions

### 1. 项目模型与默认项目

```text
projects
  id TEXT PK
  owner_identity_id TEXT NOT NULL
  name TEXT NOT NULL
  root_dir TEXT NOT NULL              -- 规范化后的绝对路径
  is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0,1))
  created_at / updated_at DATETIME NOT NULL
UNIQUE(owner_identity_id, root_dir)
-- 部分唯一索引保证每用户最多一个默认项目
CREATE UNIQUE INDEX ux_projects_default ON projects(owner_identity_id) WHERE is_default = 1
```

- `conversations` 增 `cwd TEXT`、`project_id TEXT REFERENCES projects(id) ON DELETE SET NULL`，并建
  `(project_id, updated_at)` 与 `cwd` 索引。
- 所有 API 以当前已认证身份（与现有会话一致的身份解析）过滤 `owner_identity_id`；不属于当前用户的
  project id 对外表现为不存在（404），管理员默认不跨用户读取项目。
- 项目名：创建/修改时若 `name` 为空（或未提供），取规范化 `root_dir` 的 basename；若根目录是
  filesystem root，则取根路径字符串本身（`/` 或 `C:\`）。
- 默认项目懒创建：`ensure_default_project(identity)` 在项目列表、会话创建、会话列表等需要时执行；
  `root_dir = resolve_home_dir()`，`name = default_name(root_dir)`，`is_default = 1`。
  `resolve_home_dir()` 先读 `HOME` 再读 `USERPROFILE`，均缺失时返回明确错误而不是使用进程 cwd。
- 默认项目不能删除（400/409 `default_project_required`）；允许修改名称与根目录。
- `PATCH /api/projects/{id}` 修改 `root_dir` 时必须校验目录存在、可访问且为目录；`name` 修改不要求
  目录仍存在（目录暂时消失时仍允许改名/修复路径）。目录不存在时返回 400 `invalid_project_root`。

### 2. 未归属与历史会话

- 不要求数据迁移/回填：历史 `cwd/project_id IS NULL` 为合法状态。
- 会话创建/更新只接受目录 `cwd`（不接受 `project_id`）：
  - 后端按 `cwd` 解析当前用户项目；不存在时自动创建（名称=目录 basename）；
  - 会话表同时保存 `cwd` 与解析后的 `project_id`；响应提供 `cwd/project_id/project_name`；
  - `cwd = null` 回到用户默认项目 home；
  - 不检查运行状态；运行中的当前执行保持原 cwd，后续执行使用新目录；
  - 删除/修改项目不影响已有会话 `cwd`；侧边栏按 `project_id` 分组，项目缺失时按目录 basename 回退。
- `GET /api/chat/conversations` 支持可选 `?project_id=` 过滤，按解析后的 `project_id` 分组。
- 会话响应返回 `cwd`、`project_id`、`project_name`；若默认项目未创建则先懒创建。

### 3. 会话运行目录与内部存储隔离

- `QuickPiRuntimeConfig` / runtime create 支持传入 `workspace_override: Option<PathBuf>`（或等价
  项目 cwd 参数）。会话执行路径解析：

  ```text
  project = effective_project(conversation)
  cwd     = project.root_dir
  session state -> <data_root>/agent/sessions/<conversation>.jsonl  （不变）
  attachments   -> <data_root>/files/chat/<conversation>/          （不变）
  ```

- 工具运行时：`cwd = project.root_dir`，`AllowedRoots` 加入 `project.root_dir`，继续保留现有
  附件目录与 disks 等 allowed roots；启动时若 `root_dir` 已不存在/不是目录，返回明确错误
  `project_root_missing`（不清空/不自动回退到内部 workspace，避免在错误目录执行）。
- 项目目录可读写由现有文件/命令工具基于 allowed roots 生效；项目目录不得被会话删除逻辑清理。
- `QuickPiSession` 缓存 fingerprint 除模型指纹外 MUST 包含会话有效 `cwd`；
  变化时丢弃非运行中的旧 session，下一次发送按新 cwd 重新创建并由 SQLite 历史恢复。
  如果旧 session 正在运行，不强制中断；完成后的下一次发送再重建。
- 历史 `NULL` 会话按默认项目根目录执行；内部 `<agent_dir>/workspace/<conversation>` 不再作为产品会话
  的默认 cwd（测试/内部 fallback 可保留实现路径，但产品入口必须显式传项目目录）。

### 4. 项目 CRUD API

```text
GET    /api/projects
POST   /api/projects                 {root_dir, name?}
GET    /api/projects/{id}
PATCH  /api/projects/{id}            {name?, root_dir?}
DELETE /api/projects/{id}
```

错误码：

- `invalid_project_root`：空路径、非绝对/无法规范化、不存在、不是目录、不可访问；
- `project_root_exists`（409）：同一用户 `root_dir` 重复；
- `default_project_required`（409）：删除默认项目；
- `not_found`（404）：项目不存在或不属于当前用户。

删除非默认项目：事务内把引用它的 `conversations.project_id` 置 `NULL`，保留会话 `cwd` 不变；不递归删除文件、不删会话。

### 5. 统一目录浏览 API（参考 pi-star `routes/misc.rs`）

路由挂在已认证 API 下（`/api/fs/browse`，最终命名实现时保持一处常量）：`GET /api/fs/browse`、
`POST /api/fs/browse`。

`GET /api/fs/browse?path=<dir>&showHidden=0|1`：

- 所有请求走现有登录认证；返回 `Cache-Control: no-store`。
- `path` 省略/空 -> 用户主目录（`home_dir()`）；错误/homes 缺失使用明确 4xx。
- 路径规范化：展开 `~` / `~/` / `~\`；兼容 Windows Git Bash/MSYS 风格盘符路径；相对路径相对于
  后端进程当前目录补全；规范化（canonicalize 失败时可 lexical simplify）后返回实际浏览路径。
- `showHidden` 缺省为 true（兼容旧调用）；`0|false` 隐藏：所有平台 dot 开头目录 + Windows hidden
  attribute 目录。
- 只返回目录（含指向目录的符号链接），每项 `{name, path, modifiedMs}`；`modifiedMs` 为 Unix 毫秒，
  读取失败为 `null`；按 name 排序后返回（前端可重排）。
- 响应：`{path, homePath, parentPath, directories}`；路径不是目录/不存在返回 404 `not_found`，
  非目录或非法路径返回 4xx；
- `POST /api/fs/browse {path, name}`：在 `path` 下创建单个子目录并返回 `{success:true, path}`；
  - `name` trim 后非空、不能是 `.`/`..`、不能含 `/` 或 `\`，否则 400；
  - 父目录不存在/非目录 404/400；已存在返回 409；创建成功返回新目录路径；
  - 这是选择器“新建目录”专用，不递归创建父目录。

### 6. Web DirectoryPicker 规范（Pi Star 对齐）

新增 `web/src/components/DirectoryPicker.jsx`（或等价）与纯函数模块 `web/src/lib/directory-picker.js`：

- **打开方式**：由项目设置弹窗/会话项目选择器调用，`initialPath` 默认当前项目路径或用户主目录；
  portal 到 `document.body`，覆盖整个视口，层级高于普通 Modal；不使用系统目录选择器。
- **布局**（参考 Pi Star）：520px 宽上限、`min(620px, 100dvh-16px)` 高上限、纵向 flex；
  窄屏 `max-width: calc(100vw - 16px)`，移动端按钮/列表项最小触控高度 44px，统一使用 ActForce
  的 Tailwind token（`bg-card` / `border-border` / `text-foreground` / `text-muted-foreground` /
  `bg-primary` 等），不引入 pi-star 专用 CSS 变量。
- **顶部**：标题「选择目录」+ 关闭按钮（busy 时禁用）。
- **路径栏**：
  - 上级按钮（根目录/Windows 盘符根目录时禁用）；
  - 路径输入框（默认 autofocus、monospace、自动补全关闭、spellcheck=false），回车/「转到」提交；
  - 提交空/loading 时禁用；输入变化清除旧错误。
- **错误显示**：加载/选择错误固定在列表上方、不沉底，`role="alert"`，长错误可换行。
- **浏览选项栏**：Home 链接（到 `homePath`，当前已在主目录禁用）；文件夹数量（filter 后数量或总数，
  遵循 Pi Star）；排序 select（名称/修改时间，localStorage 记忆）；显示隐藏文件夹 checkbox
  （localStorage 记忆）；偏好 key 使用 ActForce 命名空间。
- **列表**：仅目录行；每行文件夹图标 + 名称（超长省略）+ 修改时间（今天显示时间、同年月日、跨年
  年月日，locale 格式化）；点击进入目录（不提交选择）；loading 文案；空目录/无匹配文案；长列表滚动。
- **路径输入过滤**：实现 Pi Star `directoryFilterText` 语义：输入 `/current/sub` 过滤 `sub`；
  输入相对名过滤当前目录项；绝对/无关路径/结尾分隔符/`..` 不参与过滤；`filterDirectoryEntries`
  大小写不敏感；' ' 重置显示全部。
- **新建目录**：footer 左侧「新建目录」按钮打开内嵌小弹窗；输入单个目录名并创建；成功后进入新目录
  而不是直接选择；失败在弹窗内显示错误；创建中禁用重复提交和关闭。
- **footer**：左侧新建目录；右侧取消 + 主按钮「选择此文件夹」（busy 时显示“检查中…”）；
  仅当 `currentPath` 非空、`!loading`、`!busy` 且 `pathInput.trim() === currentPath`（无未打开路径）
  时允许选择；未打开路径时提示「选择前请先打开此路径」。
- **交互与竞态**（必须复刻 Pi Star 保护）：
  - 遮罩点击只有 pointerdown 与 click 都发生在遮罩本身才取消，避免在路径框拖选文本误关闭；
  - Escape 取消（busy 时忽略）；错误置顶；
  - 浏览请求递增序号，只有最新请求结果能更新状态/结束 loading（避免开发 StrictMode/快速导航
    旧响应覆盖新目录）；
  - 编辑计数：若请求返回前用户修改了路径输入，只更新列表/currentPath，不覆盖用户正在输入的文字；
    提交路径后再次导航。
- **可访问性**：`role="dialog" aria-modal="true"` + aria-label；路径输入 label（可视觉隐藏）；
  按钮 title/aria-label；错误 `role="alert"`；焦点留在弹窗内（至少 initial focus 路径输入），
  关闭后由调用方还焦点。
- **组件 API**：`<DirectoryPicker initialPath busy error onCancel onSelect={(path)=>{}} />`；
  内部可附带 `loading`/`loadError`；网络请求携带 `getAuthHeaders()`，非 2xx/`{error}` 抛出可读消息。

### 7. 项目 UI 与会话选择

- **设置 → 项目**（`/settings/projects`，个人设置区，所有登录用户可见）：
  - 列表显示：默认项目置顶带「默认」徽标；名称、根目录、会话数量（可选）、更新时间；
  - 新建项目直接打开 `DirectoryPicker` 选目录并创建；编辑弹窗用于改名/调整主目录，含「选择目录」按钮打开 `DirectoryPicker`；
  - 选择目录成功写回路径；当名称为空或仍等于旧目录 basename 时自动更新名称为新 basename；
  - 提示：“项目目录是本地用户文件目录，会话中的 Agent 可读写该目录；与系统存储目录无关。”
  - 默认项目无删除按钮；其他项目删除确认文案说明保留会话与磁盘文件，会话回落到默认项目。
- **会话项目选择**（简化入口，不做绕行流程）：
  - 新建会话默认使用默认项目/上次选择的有效项目；
  - 已有会话输入区下方显示 `项目：<名称> ▾`，下拉直接列出当前用户已有项目目录（名称 + `root_dir`）
    以及「新项目」；
  - 点击「新项目」直接打开统一 `DirectoryPicker`，选中的目录写入草稿/会话 `cwd`；首次发送会话时
    由后端解析/自动创建项目并返回 `project_id/name`；
  - 已有会话切换目录调用 `PATCH /api/chat/conversations/{id} {cwd}`，不检查运行中状态；
  - 点击 `+` 只进入 `/chat` 新会话草稿界面，第一次发送时才创建后端会话，创建成功后加入侧边栏并
    跳转 `/chat/ai/:id`；未发送离开不产生会话；
  - 侧边栏 AI 会话行显示项目名称/文件夹图标（紧凑，不破坏现有行高）；显示菜单可切换“按项目分组”
    或按项目筛选；筛选仅作用于当前用户的会话与项目；
  - 只显示/选择当前用户项目；其他用户项目 id 即使被伪造也不出现在 UI 且 API 404。

### 8. 安全、隐私与边界

- 项目路径是后端机器上的本地路径，与浏览器所在机器无关；桌面/本地部署双方同机。文档需明确该前提。
- 项目列表/详情/PATCH/DELETE 均按当前身份归属过滤；管理员默认不绕过归属。
- 目录浏览 API 仅已认证用户可用，返回后端本地文件系统目录；与项目归属是两层：浏览是选择器能力，
  项目才是持久化私有关联。不得把目录浏览结果写入其他用户可见的数据。
- 默认项目根目录指用户 home；不把 `data_root`、`agent_dir`、chat attachments 目录自动作为项目目录，
  也不把项目目录放进数据清理/备份逻辑。
- 路径规范化防止 `..` 逃逸展示；API 返回规范化后的实际路径；符号链接按实际 `is_dir` 判断（遵循 Pi Star）。

## Risks / Trade-offs

- **修改根目录时存在运行中会话**：按需求不做检查/阻塞；运行中任务仍使用旧 cwd 完成，下一轮切换到新目录。
  风险是同一会话前后文件上下文变化，需在 UI 显示项目路径并依赖历史消息解释。
- **默认根目录是 `$HOME`**：文件/命令工具可读写范围较大，符合“用户本地文件目录”定位，但比内部沙箱宽；
  实现必须在工具说明/项目页面明确提示该目录会被 Agent 读写；如后续需要可加项目级只读/受限开关，不在本变更。
- **历史 null 不迁移**：API 需在读取/运行处统一解析为默认项目，避免各分支各自 fallback 导致不一致。
- **目录浏览器暴露服务器本地目录**：仅登录用户可用；多人共享一个后端时看到的是后端进程用户的文件系统，
  文档必须写明桌面/本地部署前提；不提供远程客户端浏览器目录选择。
- **Pi Star 组件依赖自研 CSS/变量**：ActForce 需重写为 Tailwind token 与 i18n key，纯函数部分可参考其
  逻辑并用单元测试锁定过滤/排序/修改时间语义。
- **路径大小写/分隔符**：Windows 盘符与大小写比较需沿用 Pi Star 的 comparable 规则与后端简化路径逻辑，
  避免相同目录被当成不同项目。

## Migration Plan

1. 新增迁移 `00xx_projects.up.sql`：建 `projects` 表、部分唯一默认索引、用户根目录唯一索引、
   `conversations.cwd` 与 `conversations.project_id` 列/外键/索引；down 可回滚。
2. 不写入历史项目数据；启动/读取时懒创建各用户默认项目；`cwd/project_id IS NULL` 保持合法。
3. 部署后首次访问项目列表/创建会话自动生成默认项目（用户 home），无需数据回填任务。

## Open Questions

- 无阻塞问题：会话创建只传目录 `cwd`，后端解析并写入 `project_id/name` 用于分组；默认目录为用户
  本地根目录，历史 null 不做迁移，不做运行中检查，目录选择统一不使用系统选择器。
