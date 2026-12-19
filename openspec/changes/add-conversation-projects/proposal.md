# Proposal

## Why

ActForce 的 AI 会话目前没有“项目”概念：每个会话虽然能读写附件目录和局部沙箱目录，但用户无法把一组会话
绑定到自己的本地工作目录，也无法在 UI 里选择项目根目录或在同一项目下复用文件上下文。QuickPI 当前把会话
cwd 固定为 `<data_root>/agent/workspace/<conversation_id>`，这不是用户想要的“会话可读写的用户文件目录”，
且与内部 session 状态、附件存储混在一起。

同时，Web 端需要一个统一、可控的本地目录选择体验。Pi Star 已有的 `DirectoryPicker` 实现了目录浏览、
路径跳转、上级/主目录、隐藏目录显示、排序、实时过滤、新建子目录和竞态防护，适合作为 ActForce 的参考规范，
但 ActForce 使用自己的认证、i18n 与 UI token，不直接复用其业务接口。

## What Changes

- **用户私有项目**：新增 `projects`，会话保存 `cwd` 与由后端从 `cwd` 解析出的 `project_id`。项目属于
  当前用户，不共享；项目主目录 `root_dir` 是用户本地的绝对目录路径，仅作为会话 Agent 可读写的用户文件
  目录，与 SQLite、QuickPI session 状态、附件、内部 workspace 等存储路径完全无关。
- **默认项目与按目录解析**：每个用户自动拥有一个默认项目，`root_dir` 默认为后端进程所在机器的用户本地
  根目录（`$HOME` / `%USERPROFILE%`），名称默认取目录 basename（可修改）。默认项目不可删除。
  会话创建/更新请求只传目录 `cwd`，不传 `project_id`；后端按目录复用已有项目或自动创建新项目，
  会话响应返回 `cwd`、`project_id` 与 `project_name`，供侧边栏按 `project_id` 分组。未传目录及历史
  `NULL` 会话按默认项目解释；不做批量历史迁移。
- **项目 CRUD 与归属隔离**：`GET/POST/PATCH/DELETE /api/projects`，全部按当前认证用户过滤；默认项目
  拒绝删除；同一用户的 `root_dir` 唯一；删除非默认项目只删除配置并把其会话置空/回落到默认项目，
  不删除任何磁盘文件。
- **目录选择统一**：实现一个全端统一的 Web `DirectoryPicker` 弹窗与后端目录浏览接口，不使用系统目录
  选择器，桌面/Web 共用同一套交互与 API。功能对照 Pi Star：路径输入与「转到」、上级目录、主目录、
  显示隐藏文件夹、按名称/修改时间排序、输入路径实时过滤当前目录、新建子目录、选择当前文件夹、
  错误置顶显示、竞态与编辑保护、移动端可用性。偏好（显示隐藏、排序）写 `localStorage`。
- **目录 API**：`GET /api/fs/browse?path=&showHidden=` 返回规范化路径、主目录、父目录与子目录列表；
  `POST /api/fs/browse` 在当前目录下创建单个子目录。路径规范化复用 Pi Star 风格：展开 `~`、兼容
  Windows shell 路径、相对路径补全为绝对路径、规范化后返回。
- **会话运行时**：发送消息时，会话有效目录 = 所属项目 `root_dir`（未归属/历史 null 使用默认项目目录）。
  QuickPI 以该目录作为工具 cwd 并加入 allowed roots；内部 session 状态仍存 `<data_root>/agent`，
  附件仍存原附件目录；两者都不写入项目目录。修改项目 `root_dir` 不检查运行中会话、不返回 busy；
  后续新一轮执行使用新目录，已运行任务按原 cwd 完成。
- **会话 UI**：会话输入区下方提供项目选择器，直接列出当前用户已有项目目录和「新项目」；选择「新项目」
  直接打开统一 `DirectoryPicker`，选目录后以目录名创建并立即关联会话；侧边栏 AI 会话显示项目标记并
  支持按项目筛选/分组；设置中新增「项目」页面，新建同样直接选择目录，编辑时使用统一 `DirectoryPicker`。
- **明确不做**：项目共享、成员/可见范围、系统原生目录选择器、项目文件上传/同步、把项目目录暴露到
  频道或连接器权限模型、强制检查运行中会话、历史项目关系数据迁移。

## Capabilities

### New Capabilities

- `projects`: 用户私有项目、默认项目、主目录约束、CRUD API 与删除/唯一性语义。
- `conversation-projects`: 会话的项目归属、默认回落、运行时 cwd/allowed roots、缓存失效与会话 UI 选择。
- `directory-picker`: 统一的 Web 目录选择器交互规范、偏好持久化、后端目录浏览/创建接口与 Pi Star 对齐细节。

## Impact

- 数据库：新增 `projects` 表与 `conversations.project_id` 迁移（含 down），用户级唯一约束与查询索引。
- 后端：新增 `projects` 域模块与 REST；`chat.rs` / `database.rs` 接入 `cwd` 创建、按目录解析项目、PATCH、列表响应；
  QuickPI runtime 支持覆盖会话 workspace/cwd 与缓存 fingerprint；新增 `/api/fs/browse` 路由。
- 前端：新增 `DirectoryPicker`、目录选择辅助函数与测试、项目设置页、会话项目选择器、侧边栏项目标记/
  筛选分组；补中英文文案与无障碍属性。
- 兼容：历史会话 `cwd/project_id` 为 `NULL` 时按默认项目解释；旧客户端不传 `cwd` 仍可创建会话。
- 非目标：多工作区/多租户、项目共享、目录远程同步、系统原生目录选择器、项目内文件管理器改造。
