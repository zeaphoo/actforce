# Tasks

## 0. 范围与决策确认

- [x] 0.1 评审确认：项目为当前用户私有、默认项目根目录为后端所在机器用户本地根目录、历史 `project_id`
      保持 `NULL` 并按默认项目解释、不检查运行中会话、目录选择统一走 Web DirectoryPicker、不使用系统
      目录选择器；验证：结论与 `design.md` 一致并记录评审结果
- [x] 0.2 确认项目目录与 session workspace / 附件目录 / `ACTFORCE_DATA_ROOT` 的边界，不把项目目录纳入
      任何内部清理或备份迁移；验证：设计评审通过并写入实现注释/文档

## 1. 数据库与存储层

- [x] 1.1 新增迁移 `00xx_projects.up.sql` / `.down.sql`：创建 `projects` 表
      （`id`、`owner_identity_id`、`name`、`root_dir`、`is_default`、`created_at`、`updated_at`），
      添加 `(owner_identity_id, root_dir)` 唯一索引与每用户默认项目部分唯一索引；为 `conversations`
      增加可空 `project_id` 外键 `ON DELETE SET NULL` 与 `(project_id, updated_at)` 索引；验证：空库与
      含旧会话库各跑一次 up → down → up，旧会话可读且 `project_id = NULL`
- [x] 1.2 在 `models.rs` 增加 `Project` / API DTO；在 `database.rs` 增加项目查询/创建/更新/删除与默认项目
      懒创建函数；验证：单测覆盖创建、默认名称（basename/root）、查询归属、每用户唯一默认
- [x] 1.3 实现 `resolve_home_dir()`（`HOME` → `USERPROFILE` → 明确错误）与路径规范化/目录校验辅助；
      验证：单测覆盖 `~`、Windows 盘符/分隔符、相对路径、不存在/非目录/不可访问
- [x] 1.4 实现会话项目字段读写：`create_conversation_with_model` 接受 `project_id`、未传时写默认项目 id；
      `get_conversations_by_identity` 返回 `project_id` 与 join/解析默认有效项目；`PATCH` 支持
      `project_id` 与 `null`；验证：单测覆盖新会话默认项目、旧 null 会话、显式项目、切换/清空
- [x] 1.5 实现删除项目事务：默认项目拒绝删除；非默认项目删除后引用会话 `project_id` 置空/回落默认，
      不删除文件与会话；验证：单测覆盖默认拒绝、非默认删除后会话回落与磁盘目录保留

## 2. 项目 REST API

- [x] 2.1 注册 `/api/projects`（GET/POST）与 `/api/projects/{id}`（GET/PATCH/DELETE）到现有认证路由；
      验证：未认证 401、普通用户只读写自己的项目、跨用户 404
- [x] 2.2 实现项目列表/详情/创建/更新/删除 handler 与稳定错误码：`invalid_project_root`、
      `project_root_exists`、`default_project_required`、`not_found`；验证：集成测试覆盖成功与每个失败分支
- [x] 2.3 实现默认项目懒创建并接入项目列表、项目创建前/会话创建路径；验证：新用户首次 GET 项目返回
      默认项目，名字为 home basename、路径为 home
- [x] 2.4 扩展会话 HTTP API：`POST /api/chat/conversations` 接受 `project_id`；
      `PATCH /api/chat/conversations/{id}` 支持 `project_id`/null；列表支持 `?project_id=`；
      响应增加 `project_id`/`project_name`/`effective_project_id`；验证：接口测试覆盖默认、指定、越权 404、
      运行中切换成功（不返回 409）、列表过滤包含 null 默认会话
- [x] 2.5 验证项目目录修改不检查运行中会话；运行中更新 `root_dir` 返回 200；验证：模拟 running 会话/
      状态调用 PATCH 成功

## 3. 目录浏览 API

- [x] 3.1 新增 `GET /api/fs/browse`：实现 `path`/`showHidden`、路径规范化（`~`、Windows shell 路径、
      相对路径、canonicalize/lexical simplify）、仅目录列举（含 symlink 目录）、`modifiedMs`、name 排序、
      `{path, homePath, parentPath, directories}` 响应、`Cache-Control: no-store`；验证：路由集成测试覆盖
      默认 home、指定目录、隐藏开关、symlink 目录、文件被过滤、非法/不存在路径 4xx
- [x] 3.2 实现隐藏目录判定：全平台 dot 前缀 + Windows hidden attribute；验证：单测/集成测试覆盖
      `showHidden=0/1` 与缺省 true
- [x] 3.3 新增 `POST /api/fs/browse {path, name}`：校验单段目录名、父目录存在、重复 409、成功返回
      `{success, path}` 且不递归建父目录；验证：集成测试覆盖成功、重复 409、`..`/斜杠/空白 400、父目录
      缺失 4xx
- [x] 3.4 确认目录 API 走现有登录认证且仅返回本地目录信息，不写项目数据；验证：401 与响应不包含
      其他用户项目信息

## 4. 目录选择器前端组件（参考 Pi Star）

- [x] 4.1 新增 `web/src/lib/directory-picker.js` 纯函数：`sortDirectoryEntries`、
      `directoryFilterText`、`filterDirectoryEntries`、`formatDirectoryModified`；
      验证：新增单元测试覆盖 Pi Star 对应用例（名称/修改时间排序、路径过滤/无关路径/Windows 分隔符、
      大小写过滤、当天/同年/跨年/null 时间格式化）
- [x] 4.2 新增 `web/src/components/DirectoryPicker.jsx` 骨架：portal 到 `document.body`、遮罩/面板尺寸与
      Tailwind token、标题/关闭、路径表单（上级/输入/转到）、Home/计数、排序/隐藏选项、仅目录列表、
      错误置顶、footer（新建/取消/选择此文件夹）；验证：项目内可打开并展示主目录子目录
- [x] 4.3 实现路径导航：初始 `initialPath`/主目录加载、点击目录进入、上级/Home、路径提交、根路径上级
      禁用、loading/空状态/无匹配文案；验证：手动烟测与组件逻辑测试
- [x] 4.4 实现纯函数接入：路径输入实时过滤当前目录、排序/隐藏偏好读写 `localStorage`（ActForce 命名
      空间）、隐藏开关切换重新加载当前目录；验证：切换/刷新后偏好保持，过滤行为符合 spec
- [x] 4.5 实现竞态与编辑保护：请求序号只应用最新响应、编辑计数不覆盖用户输入、错误清空与
      `role="alert"` 展示；验证：模拟慢请求/快速导航/输入中返回的测试或烟测
- [x] 4.6 实现关闭交互：遮罩仅在 pointerdown 与 click 都在遮罩时取消、Escape 取消、busy 禁用取消/关闭；
      验证：拖选路径文本释放到遮罩不关闭；busy 时不可关闭
- [x] 4.7 实现新建目录内嵌弹窗：单段名校验、提交调用 `POST /api/fs/browse`、成功后进入新目录而非直接
      选中、失败弹窗内显示、创建中防重复；验证：成功/重复 409/非法名流程
- [x] 4.8 实现选择约束：`canSelect = currentPath && !loading && !busy && pathInput.trim() === currentPath`；
      未打开路径时禁用并提示；busy 显示“检查中…”；确认后回调 `onSelect(currentPath)`；验证：各状态按钮
      启用/禁用测试
- [x] 4.9 实现可访问性与移动端样式：`role="dialog" aria-modal`、隐藏 label、title/aria-label、初始焦点、
      错误 aria、窄屏宽高限制与触控 44px；验证：键盘操作/Escape/小屏烟测
- [x] 4.10 接入认证与错误处理：请求带 `getAuthHeaders()`，非 2xx/`{error}` 转换为可读错误，清空旧错误；
      验证：401/404/409 展示正确文案
- [x] 4.11 补全 `directoryPicker.*` 中英文 i18n 文案（对齐 Pi Star 文案与 ActForce 术语），无缺失 key；
      验证：中英切换烟测

## 5. 项目设置 UI 与会话项目选择

- [x] 5.1 新增「设置 → 项目」路由与导航项（个人设置区）；实现项目列表：默认项目置顶/默认徽标、名称、
      根目录、会话数（可选）、编辑/删除入口；验证：普通用户可进入且只看到自己的项目
- [x] 5.2 实现项目页：新建项目直接打开 `DirectoryPicker` 选目录并创建；编辑弹窗支持改名/主目录 +
      「选择目录」打开 `DirectoryPicker`；展示“本地用户文件目录/与系统存储无关”提示；验证：创建/编辑/取消流程
- [x] 5.3 实现默认项目不可删除、自定义项目删除确认与错误提示；验证：删除自定义项目后列表与会话回落
      默认项目，磁盘目录不变
- [x] 5.4 前端 API 封装：`listProjects/createProject/updateProject/deleteProject` 与 `createConversation`
      支持 `projectId`、`updateConversationProject` 或扩展 PATCH；验证：请求体/错误解析测试
- [x] 5.5 AI 会话数据层（`aiThreads.js` 等）保存 `projectId`/`projectName`，提供项目列表 hook 与默认项目
      选择；验证：加载会话/项目、新建会话默认项目、切换项目更新本地 store
- [x] 5.6 会话输入区下方项目选择器：直接列出已有项目目录（名称 + 路径）与「新项目」；新项目直接打开
      `DirectoryPicker` 选目录创建并立即关联会话（已有目录复用），切换调用 PATCH，失败提示；不因运行中
      禁用；验证：已有项目切换/选目录新建/错误处理
- [x] 5.7 侧边栏 AI 会话显示项目名称/文件夹标记，支持按项目筛选/分组（与现有时钟分组/排序兼容）；
      验证：切换项目后行标识与筛选结果正确，不显示其他用户项目
- [x] 5.8 补全项目与选择器相关中英文文案；验证：语言切换无缺失 key

## 6. 运行时集成（QuickPI）

- [x] 6.1 扩展 `QuickPiRuntimeConfig` / `QuickPiRuntime::create` 支持显式 `workspace/cwd override`：传入
      项目 `root_dir` 时使用该目录为 cwd/allowed root，仍创建/使用 `<agent_dir>/sessions` 存状态，不写
      项目目录；验证：单测/集成测试检查 cwd、allowed roots 与 session 文件位置
- [x] 6.2 聊天发送路径解析会话有效项目并传入 cwd：显式项目 → project root；NULL/未归属 → 默认项目
      root；root 不存在返回 `project_root_missing` 可读错误，不落入内部 workspace；验证：两类会话 cwd
      断言与缺失目录错误
- [x] 6.3 将项目 id + 规范化 root_dir 纳入 QuickPI session 缓存 fingerprint/失效逻辑：修改项目 root、
      切换会话项目、删除项目后下一次执行重建；运行中的旧 session 不强制中断；验证：单测/集成测试覆盖
      改 root、切换项目、删项目回落
- [x] 6.4 保留既有附件/内部存储行为：附件仍走原 `files/chat/<conversation>`，删除会话/项目不删项目
      目录；验证：运行后检查项目目录仅含工具/用户文件，删除操作不递归删除 root

## 7. 文档、验收与归档

- [x] 7.1 更新/新增文档说明项目概念、默认项目在用户根目录、项目目录与内部存储无关、未归属/null 语义、
      本地部署前提、统一目录选择器接口与行为；验证：文档评审通过
- [x] 7.2 运行 `cargo test -p actforce-core`（含新增项目/目录 API/运行时测试）与
      `cd web && pnpm build`（含新增前端单测若配置）；验证：全部通过
- [ ] 7.3 烟测完整流程：设置 → 项目新建（经 DirectoryPicker 选择/新建目录）→ 自动名称 → 新会话选择项目
      → 发送消息 cwd 正确 → 切换项目/修改目录 → 无运行检查阻断 → 删除自定义项目回落默认 → 历史 null
      会话使用默认根目录
- [ ] 7.4 烟测目录选择器：路径跳转/上级/Home/隐藏开关/排序/输入过滤/新建目录/未提交路径禁用选择/
      拖选遮罩不关闭/快速导航旧响应不覆盖/移动端布局
- [x] 7.5 运行 `openspec validate add-conversation-projects --strict`，确认全部通过；实现完成并验收后按
      OpenSpec 流程归档变更
